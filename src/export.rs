//! Collision-safe local file publication.
//!
//! Exports are written to a unique task-owned staging file in the destination
//! directory and then published with an atomic rename (or a hard link where
//! the filesystem lacks it) that never overwrites an existing file. The staging file is always removed, including
//! after cancellation or failure. No unrelated file is ever touched.

use std::fs::{File, OpenOptions, create_dir_all, hard_link, remove_file};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::file_io::{rename_noreplace, rename_noreplace_unsupported};
use crate::report::{ReportFormat, csv_safe};
use crate::storage::{Storage, StorageError};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// A process-unique token for staging and final names.
pub fn unique_token() -> String {
    format!(
        "{}-{}-{}",
        std::process::id(),
        crate::model::unix_millis(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    )
}

/// Publish in-memory bytes without overwriting an existing file.
pub fn publish_bytes(
    directory: &Path,
    stem: &str,
    extension: &str,
    bytes: &[u8],
) -> io::Result<PathBuf> {
    publish_with(directory, stem, extension, |file| file.write_all(bytes)).map(|(path, ())| path)
}

/// Write through a callback into a staging file, then publish atomically.
///
/// The callback may stream large data. If it fails, or the process is
/// cancelled by returning an error, nothing is published.
pub fn publish_with<T>(
    directory: &Path,
    stem: &str,
    extension: &str,
    write: impl FnOnce(&mut BufWriter<File>) -> io::Result<T>,
) -> io::Result<(PathBuf, T)> {
    create_dir_all(directory)?;
    if !directory.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            format!("{} is not a directory", directory.display()),
        ));
    }
    let extension = extension.trim_start_matches('.');
    let token = unique_token();
    let staging = directory.join(format!(".{stem}-{token}.part"));
    let mut file = BufWriter::new(
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staging)?,
    );
    let written = write(&mut file).and_then(|value| {
        file.flush()?;
        file.get_ref().sync_all()?;
        Ok(value)
    });
    let value = match written {
        Ok(value) => value,
        Err(error) => {
            let _ = remove_file(&staging);
            return Err(error);
        }
    };
    drop(file);
    // The staging name is ours. A collision only repeats the publication step,
    // never the data write. FAT and exFAT have no hard links, and some network
    // filesystems have no exclusive rename.
    let mut last_error = None;
    for attempt in 0..100 {
        let final_path = directory.join(format!("{stem}-{token}-{attempt}.{extension}"));
        let published = match rename_noreplace(&staging, &final_path) {
            Err(error) if rename_noreplace_unsupported(&error) => hard_link(&staging, &final_path)
                .map(|()| {
                    let _ = remove_file(&staging);
                }),
            result => result,
        };
        match published {
            Ok(()) => return Ok((final_path, value)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => last_error = Some(error),
            Err(error) => {
                let _ = remove_file(&staging);
                return Err(error);
            }
        }
    }
    let _ = remove_file(&staging);
    Err(last_error.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate a unique export filename",
        )
    }))
}

/// Stream one recorded session to a collision-safe CSV or JSON export.
///
/// Rows are read from SQLite in bounded batches, so memory use does not grow
/// with the length of the recording. `progress` receives the number of rows
/// actually written, and `cancel` stops the export without publishing a
/// partial file.
pub fn export_session(
    database: &Path,
    directory: &Path,
    session_id: i64,
    format: ReportFormat,
    cancel: &AtomicBool,
    progress: &AtomicU64,
) -> Result<String, String> {
    let storage = Storage::open_read_only(database).map_err(|error| error.to_string())?;
    let total = storage
        .sample_count(session_id)
        .map_err(|error| error.to_string())?;
    let extension = if format == ReportFormat::Json {
        "json"
    } else {
        "csv"
    };
    let interrupted = || std::io::Error::new(std::io::ErrorKind::Interrupted, "export cancelled");
    let (path, ()) = publish_with(
        directory,
        &format!("session-{session_id}"),
        extension,
        |file| {
            let mut written = 0u64;
            match format {
                ReportFormat::Json => {
                    file.write_all(b"[\n")?;
                    let mut first = true;
                    storage
                        .for_each_sample(session_id, 512, |rows| {
                            if cancel.load(Ordering::Relaxed) {
                                return Err(StorageError::Io(interrupted()));
                            }
                            for row in rows {
                                if !first {
                                    file.write_all(b",\n")?;
                                }
                                first = false;
                                serde_json::to_writer(
                                    &mut *file,
                                    &serde_json::json!({
                                        "metric": row.metric_id,
                                        "timestamp_ms": row.timestamp_ms,
                                        "value": row.value,
                                    }),
                                )
                                .map_err(std::io::Error::other)?;
                            }
                            written += rows.len() as u64;
                            progress.store(written, Ordering::Relaxed);
                            Ok(true)
                        })
                        .map_err(|error| std::io::Error::other(error.to_string()))?;
                    file.write_all(b"\n]\n")?;
                }
                _ => {
                    let mut writer = csv::Writer::from_writer(&mut *file);
                    writer
                        .write_record(["metric", "timestamp_ms", "value"])
                        .map_err(std::io::Error::other)?;
                    storage
                        .for_each_sample(session_id, 512, |rows| {
                            if cancel.load(Ordering::Relaxed) {
                                return Err(StorageError::Io(interrupted()));
                            }
                            for row in rows {
                                writer
                                    .write_record([
                                        csv_safe(&row.metric_id),
                                        row.timestamp_ms.to_string(),
                                        row.value
                                            .map(|value| value.to_string())
                                            .unwrap_or_default(),
                                    ])
                                    .map_err(|error| {
                                        StorageError::Io(std::io::Error::other(error.to_string()))
                                    })?;
                            }
                            written += rows.len() as u64;
                            progress.store(written, Ordering::Relaxed);
                            Ok(true)
                        })
                        .map_err(|error| std::io::Error::other(error.to_string()))?;
                    writer.flush()?;
                }
            }
            Ok(())
        },
    )
    .map_err(|error| error.to_string())?;
    Ok(format!("Exported {total} samples to {}", path.display()))
}

/// Export a raw two-session comparison for one metric.
///
/// Every stored observation is streamed from SQLite; no chart-reduced value is
/// substituted for raw data. CSV and JSON include the absolute timestamp and
/// the offset from each session's start.
#[allow(clippy::too_many_arguments)]
pub fn export_comparison(
    database: &Path,
    directory: &Path,
    session_a: i64,
    session_b: i64,
    metric: &str,
    format: ReportFormat,
    cancel: &AtomicBool,
    progress: &AtomicU64,
) -> Result<String, String> {
    let storage = Storage::open_read_only(database).map_err(|error| error.to_string())?;
    let start_a = storage
        .session_started_at(session_a)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "session A does not exist".to_string())?;
    let start_b = storage
        .session_started_at(session_b)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "session B does not exist".to_string())?;
    let extension = match format {
        ReportFormat::Json => "json",
        ReportFormat::Html => "html",
        _ => "csv",
    };
    let interrupted = || std::io::Error::new(std::io::ErrorKind::Interrupted, "export cancelled");
    let sessions = [(session_a, start_a, "A"), (session_b, start_b, "B")];
    let (path, written) = publish_with(
        directory,
        &format!("comparison-{session_a}-{session_b}"),
        extension,
        |file| {
            let mut written = 0u64;
            match format {
                ReportFormat::Json => {
                    file.write_all(b"[\n")?;
                    let mut first = true;
                    for (session, start, side) in sessions {
                        storage
                            .for_each_sample(session, 512, |rows| {
                                if cancel.load(Ordering::Relaxed) {
                                    return Err(StorageError::Io(interrupted()));
                                }
                                for row in rows {
                                    if row.metric_id != metric {
                                        continue;
                                    }
                                    if !first {
                                        file.write_all(b",\n")?;
                                    }
                                    first = false;
                                    serde_json::to_writer(
                                        &mut *file,
                                        &serde_json::json!({
                                            "side": side,
                                            "session_id": session,
                                            "metric": row.metric_id,
                                            "timestamp_ms": row.timestamp_ms,
                                            "relative_ms": row.timestamp_ms.saturating_sub(start),
                                            "value": row.value,
                                        }),
                                    )
                                    .map_err(std::io::Error::other)?;
                                    written += 1;
                                }
                                progress.store(written, Ordering::Relaxed);
                                Ok(true)
                            })
                            .map_err(|error| std::io::Error::other(error.to_string()))?;
                    }
                    file.write_all(b"\n]\n")?;
                }
                ReportFormat::Html => {
                    use crate::report::html_escape;
                    file.write_all(b"<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>HardwareScope recording comparison</title><style>body{font-family:system-ui,sans-serif;background:#0f1216;color:#e6e8ec;padding:2rem}table{border-collapse:collapse;width:100%;font-size:.85rem}th,td{text-align:left;padding:.35rem .5rem;border-bottom:1px solid #232a33}th{color:#9da7b3}code{color:#9da7b3}</style></head><body>")?;
                    write!(file, "<h1>HardwareScope recording comparison</h1><p>Metric: <code>{}</code> · sessions {} and {} · generated at Unix ms {}</p><table><tr><th>Side</th><th>Session</th><th>Timestamp (ms)</th><th>Relative (ms)</th><th>Value</th></tr>", html_escape(metric), session_a, session_b, crate::model::unix_millis())?;
                    for (session, start, side) in sessions {
                        storage
                            .for_each_sample(session, 512, |rows| {
                                if cancel.load(Ordering::Relaxed) {
                                    return Err(StorageError::Io(interrupted()));
                                }
                                for row in rows {
                                    if row.metric_id != metric {
                                        continue;
                                    }
                                    let value = row
                                        .value
                                        .map(|value| value.to_string())
                                        .unwrap_or_else(|| "unavailable".to_string());
                                    write!(
                                        file,
                                        "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                                        html_escape(side),
                                        session,
                                        row.timestamp_ms,
                                        row.timestamp_ms.saturating_sub(start),
                                        html_escape(&value)
                                    )?;
                                    written += 1;
                                }
                                progress.store(written, Ordering::Relaxed);
                                Ok(true)
                            })
                            .map_err(|error| std::io::Error::other(error.to_string()))?;
                    }
                    file.write_all(
                        format!("</table><p>{written} raw observations exported. Values are exact stored samples.</p></body></html>\n")
                            .as_bytes(),
                    )?;
                }
                _ => {
                    let mut writer = csv::Writer::from_writer(&mut *file);
                    writer
                        .write_record([
                            "side",
                            "session_id",
                            "metric",
                            "timestamp_ms",
                            "relative_ms",
                            "value",
                        ])
                        .map_err(std::io::Error::other)?;
                    for (session, start, side) in sessions {
                        storage
                            .for_each_sample(session, 512, |rows| {
                                if cancel.load(Ordering::Relaxed) {
                                    return Err(StorageError::Io(interrupted()));
                                }
                                for row in rows {
                                    if row.metric_id != metric {
                                        continue;
                                    }
                                    writer
                                        .write_record([
                                            side.to_string(),
                                            session.to_string(),
                                            csv_safe(&row.metric_id),
                                            row.timestamp_ms.to_string(),
                                            row.timestamp_ms.saturating_sub(start).to_string(),
                                            row.value
                                                .map(|value| value.to_string())
                                                .unwrap_or_default(),
                                        ])
                                        .map_err(|error| {
                                            StorageError::Io(std::io::Error::other(
                                                error.to_string(),
                                            ))
                                        })?;
                                    written += 1;
                                }
                                progress.store(written, Ordering::Relaxed);
                                Ok(true)
                            })
                            .map_err(|error| std::io::Error::other(error.to_string()))?;
                    }
                    writer.flush()?;
                }
            }
            Ok(written)
        },
    )
    .map_err(|error| error.to_string())?;
    Ok(format!(
        "Exported {written} comparison rows to {}",
        path.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_exports_never_overwrite_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let first = publish_bytes(dir.path(), "report", "txt", b"first").unwrap();
        let second = publish_bytes(dir.path(), "report", "txt", b"second").unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read(&first).unwrap(), b"first");
        assert_eq!(std::fs::read(&second).unwrap(), b"second");
    }

    #[test]
    fn concurrent_publication_produces_unique_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut handles = Vec::new();
        for index in 0..8 {
            let path = dir.path().to_path_buf();
            handles.push(std::thread::spawn(move || {
                publish_bytes(&path, "concurrent", "json", format!("{index}").as_bytes()).unwrap()
            }));
        }
        let mut paths: Vec<PathBuf> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect();
        paths.sort();
        paths.dedup();
        assert_eq!(paths.len(), 8);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 8);
    }

    #[test]
    fn failed_writer_leaves_no_partial_file() {
        let dir = tempfile::tempdir().unwrap();
        let sentinel = dir.path().join("keep-me");
        std::fs::write(&sentinel, b"precious").unwrap();
        let result: io::Result<(PathBuf, ())> = publish_with(dir.path(), "broken", "csv", |file| {
            file.write_all(b"partial")?;
            Err(io::Error::other("simulated failure"))
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"precious");
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name() != "keep-me")
            .collect();
        assert!(
            leftovers.is_empty(),
            "staging file was not removed: {leftovers:?}"
        );
    }

    #[test]
    fn disk_full_during_export_is_reported_and_cleaned_up() {
        let dir = tempfile::tempdir().unwrap();
        let sentinel = dir.path().join("keep-me");
        std::fs::write(&sentinel, b"precious").unwrap();
        let result: io::Result<(PathBuf, ())> = publish_with(dir.path(), "full", "csv", |file| {
            file.write_all(b"partial")?;
            Err(io::Error::from_raw_os_error(libc::ENOSPC))
        });
        assert!(matches!(result, Err(ref error) if error.raw_os_error() == Some(libc::ENOSPC)));
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"precious");
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name() != "keep-me")
            .collect();
        assert!(
            leftovers.is_empty(),
            "no partial or staging file may remain: {leftovers:?}"
        );
    }

    #[test]
    fn destination_must_be_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        assert!(publish_bytes(&file, "a", "txt", b"x").is_err());
    }

    fn recording_database(dir: &Path, rows: u64) -> (std::path::PathBuf, i64) {
        let database = dir.join("rec.sqlite3");
        let mut storage = Storage::open(&database).unwrap();
        let id = storage.start_session("export-test", 1, 1000).unwrap();
        let batch: Vec<crate::storage::SampleRow> = (0..rows)
            .map(|index| crate::storage::SampleRow {
                metric_id: format!("metric.{}", index % 7),
                timestamp_ms: index,
                value: Some(index as f64 / 10.0),
            })
            .collect();
        for chunk in batch.chunks(256) {
            storage.insert_samples(id, chunk).unwrap();
        }
        storage
            .finish_session(id, crate::storage::SessionStatus::Completed, rows + 1)
            .unwrap();
        (database, id)
    }

    #[test]
    fn session_export_streams_all_rows_in_both_formats() {
        let dir = tempfile::tempdir().unwrap();
        let (database, session_id) = recording_database(dir.path(), 1200);
        for format in [ReportFormat::Csv, ReportFormat::Json] {
            let progress = AtomicU64::new(0);
            let message = export_session(
                &database,
                &dir.path().join("exports"),
                session_id,
                format,
                &AtomicBool::new(false),
                &progress,
            )
            .unwrap();
            assert!(message.contains("1200"));
            assert_eq!(progress.load(Ordering::Relaxed), 1200);
        }
        let exports = dir.path().join("exports");
        let files: Vec<_> = std::fs::read_dir(&exports).unwrap().flatten().collect();
        assert_eq!(files.len(), 2, "one CSV and one JSON, never overwritten");
        for entry in files {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.ends_with(".csv") {
                let mut reader = csv::Reader::from_path(entry.path()).unwrap();
                assert_eq!(reader.records().count(), 1200);
            } else {
                let parsed: serde_json::Value =
                    serde_json::from_str(&std::fs::read_to_string(entry.path()).unwrap()).unwrap();
                assert_eq!(parsed.as_array().unwrap().len(), 1200);
            }
        }
    }

    #[test]
    fn comparison_export_contains_exact_raw_rows_for_both_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("compare.sqlite3");
        let mut storage = Storage::open(&database).unwrap();
        let a = storage.start_session("A", 1_000, 1000).unwrap();
        let b = storage.start_session("B", 5_000, 2000).unwrap();
        storage
            .insert_samples(
                a,
                &[
                    crate::storage::SampleRow {
                        metric_id: "cpu".into(),
                        timestamp_ms: 1_500,
                        value: Some(1.5),
                    },
                    crate::storage::SampleRow {
                        metric_id: "other".into(),
                        timestamp_ms: 1_600,
                        value: Some(9.9),
                    },
                ],
            )
            .unwrap();
        storage
            .insert_samples(
                b,
                &[
                    crate::storage::SampleRow {
                        metric_id: "cpu".into(),
                        timestamp_ms: 5_100,
                        value: Some(2.5),
                    },
                    crate::storage::SampleRow {
                        metric_id: "cpu".into(),
                        timestamp_ms: 7_000,
                        value: None,
                    },
                ],
            )
            .unwrap();
        storage
            .finish_session(a, crate::storage::SessionStatus::Completed, 9_000)
            .unwrap();
        storage
            .finish_session(b, crate::storage::SessionStatus::Completed, 9_000)
            .unwrap();
        drop(storage);

        let exports = dir.path().join("exports");
        let progress = AtomicU64::new(0);
        export_comparison(
            &database,
            &exports,
            a,
            b,
            "cpu",
            ReportFormat::Csv,
            &AtomicBool::new(false),
            &progress,
        )
        .unwrap();
        assert_eq!(progress.load(Ordering::Relaxed), 3);
        let file = std::fs::read_dir(&exports)
            .unwrap()
            .flatten()
            .next()
            .unwrap();
        let mut reader = csv::Reader::from_path(file.path()).unwrap();
        let rows: Vec<csv::StringRecord> = reader.records().map(|row| row.unwrap()).collect();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].get(0), Some("A"));
        assert_eq!(rows[0].get(1), Some(a.to_string().as_str()));
        assert_eq!(rows[0].get(3), Some("1500"));
        assert_eq!(rows[0].get(4), Some("500"));
        assert_eq!(rows[0].get(5), Some("1.5"));
        assert_eq!(rows[1].get(0), Some("B"));
        assert_eq!(rows[1].get(1), Some(b.to_string().as_str()));
        assert_eq!(rows[1].get(4), Some("100"));
        assert_eq!(rows[2].get(5), Some(""), "missing value stays missing");
        assert!(!file.path().to_string_lossy().contains("other"));

        let json_progress = AtomicU64::new(0);
        export_comparison(
            &database,
            &exports,
            a,
            b,
            "cpu",
            ReportFormat::Json,
            &AtomicBool::new(false),
            &json_progress,
        )
        .unwrap();
        let json_file = std::fs::read_dir(&exports)
            .unwrap()
            .flatten()
            .find(|entry| entry.file_name().to_string_lossy().ends_with(".json"))
            .unwrap();
        let parsed: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(json_file.path()).unwrap()).unwrap();
        let array = parsed.as_array().unwrap();
        assert_eq!(array.len(), 3);
        assert_eq!(array[0]["side"], "A");
        assert_eq!(array[0]["relative_ms"], 500);
        assert_eq!(array[2]["value"], serde_json::Value::Null);
        assert_eq!(
            std::fs::read_dir(&exports).unwrap().count(),
            2,
            "no overwrite"
        );
    }

    #[test]
    fn html_comparison_is_self_contained_and_escaped() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("compare-html.sqlite3");
        let mut storage = Storage::open(&database).unwrap();
        let a = storage.start_session("A", 1_000, 1000).unwrap();
        let b = storage.start_session("B", 2_000, 2000).unwrap();
        let metric = "cpu<script>";
        storage
            .insert_samples(
                a,
                &[crate::storage::SampleRow {
                    metric_id: metric.to_string(),
                    timestamp_ms: 1_500,
                    value: Some(1.5),
                }],
            )
            .unwrap();
        storage
            .insert_samples(
                b,
                &[crate::storage::SampleRow {
                    metric_id: metric.to_string(),
                    timestamp_ms: 2_100,
                    value: None,
                }],
            )
            .unwrap();
        drop(storage);
        let exports = dir.path().join("exports");
        export_comparison(
            &database,
            &exports,
            a,
            b,
            metric,
            ReportFormat::Html,
            &AtomicBool::new(false),
            &AtomicU64::new(0),
        )
        .unwrap();
        let file = std::fs::read_dir(&exports)
            .unwrap()
            .flatten()
            .find(|entry| entry.file_name().to_string_lossy().ends_with(".html"))
            .unwrap();
        let html = std::fs::read_to_string(file.path()).unwrap();
        assert!(html.starts_with("<!DOCTYPE html"));
        assert!(!html.contains("<script>"), "metric must be escaped");
        assert!(html.contains("&lt;script&gt;"));
        assert!(html.contains("<td>1.5</td>"));
        assert!(html.contains("unavailable"));
        assert!(!html.contains("http://"), "no external assets");
        assert!(!html.contains("<script"));
    }

    #[test]
    fn cancelled_comparison_export_publishes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("compare.sqlite3");
        let mut storage = Storage::open(&database).unwrap();
        let a = storage.start_session("A", 0, 1000).unwrap();
        let b = storage.start_session("B", 0, 1000).unwrap();
        storage
            .insert_samples(
                a,
                &[crate::storage::SampleRow {
                    metric_id: "cpu".into(),
                    timestamp_ms: 1,
                    value: Some(1.0),
                }],
            )
            .unwrap();
        drop(storage);
        let exports = dir.path().join("exports");
        let result = export_comparison(
            &database,
            &exports,
            a,
            b,
            "cpu",
            ReportFormat::Csv,
            &AtomicBool::new(true),
            &AtomicU64::new(0),
        );
        assert!(result.is_err());
        assert_eq!(
            std::fs::read_dir(&exports)
                .map(|entries| entries.count())
                .unwrap_or(0),
            0
        );
    }

    #[test]
    fn cancelled_session_export_publishes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (database, session_id) = recording_database(dir.path(), 300);
        let exports = dir.path().join("exports");
        let result = export_session(
            &database,
            &exports,
            session_id,
            ReportFormat::Csv,
            &AtomicBool::new(true),
            &AtomicU64::new(0),
        );
        assert!(result.is_err());
        let remaining = std::fs::read_dir(&exports)
            .map(|entries| entries.count())
            .unwrap_or(0);
        assert_eq!(remaining, 0, "cancelled export must leave no partial file");
    }

    #[test]
    fn repeated_session_exports_are_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let (database, session_id) = recording_database(dir.path(), 50);
        let exports = dir.path().join("exports");
        for _ in 0..3 {
            export_session(
                &database,
                &exports,
                session_id,
                ReportFormat::Csv,
                &AtomicBool::new(false),
                &AtomicU64::new(0),
            )
            .unwrap();
        }
        assert_eq!(std::fs::read_dir(&exports).unwrap().count(), 3);
    }

    #[test]
    fn unicode_stems_are_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let path = publish_bytes(
            dir.path(),
            "raport-șț",
            "txt",
            "diacritice: ă â î ș ț".as_bytes(),
        )
        .unwrap();
        let name = path.file_name().unwrap().to_string_lossy();
        assert!(name.starts_with("raport-șț-"));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "diacritice: ă â î ș ț"
        );
    }
}
