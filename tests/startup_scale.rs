//! Repeatable local startup-cost measurement.
//!
//! Measures the work the application performs before its first frame:
//! settings loading, local history database open/migration, collector database
//! open/migration and static hardware inventory collection. It prints the
//! numbers and asserts only generous bounds, so it is a regression guard rather
//! than a precise benchmark. It does not claim GPUI frame time.

use std::time::Instant;

use hardwarescope::config::Settings;
use hardwarescope::fleet::storage::FleetStorage;
use hardwarescope::inventory::collect_inventory;
use hardwarescope::storage::{SCHEMA_VERSION, Storage};
use tempfile::TempDir;

#[test]
fn startup_work_is_measured_and_bounded() {
    let directory = TempDir::new().unwrap();
    let profile = directory.path().join("profile");
    std::fs::create_dir_all(&profile).unwrap();
    let settings_path = profile.join("settings.json");
    Settings::default().save_to(&settings_path).unwrap();

    let started = Instant::now();
    let settings = Settings::load_from(&settings_path);
    let settings_ms = started.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(
        settings.sampling_interval_ms,
        Settings::default().sampling_interval_ms
    );

    // Cold open: creates the file and migrates it to the current schema.
    let history_path = profile.join("hardwarescope.sqlite3");
    let started = Instant::now();
    let storage = Storage::open(&history_path).unwrap();
    let cold_history_ms = started.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(storage.schema_version().unwrap(), SCHEMA_VERSION);
    drop(storage);

    // Warm open: existing schema, no migration.
    let started = Instant::now();
    let storage = Storage::open(&history_path).unwrap();
    let warm_history_ms = started.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(storage.schema_version().unwrap(), SCHEMA_VERSION);
    drop(storage);

    let fleet_path = directory.path().join("fleet.db");
    let started = Instant::now();
    let fleet = FleetStorage::open(&fleet_path).unwrap();
    let cold_fleet_ms = started.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(
        fleet.schema_version(),
        hardwarescope::fleet::storage::SCHEMA_VERSION
    );
    drop(fleet);
    let started = Instant::now();
    let fleet = FleetStorage::open(&fleet_path).unwrap();
    let warm_fleet_ms = started.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(
        fleet.schema_version(),
        hardwarescope::fleet::storage::SCHEMA_VERSION
    );
    drop(fleet);

    let started = Instant::now();
    let inventory = collect_inventory();
    let inventory_ms = started.elapsed().as_secs_f64() * 1000.0;

    let total_ms = settings_ms
        + cold_history_ms
        + warm_history_ms
        + cold_fleet_ms
        + warm_fleet_ms
        + inventory_ms;
    println!(
        "startup settings_ms={settings_ms:.2} cold_history_ms={cold_history_ms:.2} \
warm_history_ms={warm_history_ms:.2} cold_fleet_ms={cold_fleet_ms:.2} \
warm_fleet_ms={warm_fleet_ms:.2} inventory_ms={inventory_ms:.2} total_ms={total_ms:.2} \
cpus={} gpus={} disks={} sensors={}",
        inventory.cpu.logical_processors,
        inventory.gpus.len(),
        inventory.disks.len(),
        inventory.sensor_chips.len()
    );
    assert!(settings_ms < 5_000.0, "settings took {settings_ms} ms");
    assert!(
        cold_history_ms < 30_000.0,
        "cold history took {cold_history_ms} ms"
    );
    assert!(
        warm_history_ms < 10_000.0,
        "warm history took {warm_history_ms} ms"
    );
    assert!(
        cold_fleet_ms < 30_000.0,
        "cold fleet took {cold_fleet_ms} ms"
    );
    assert!(
        warm_fleet_ms < 10_000.0,
        "warm fleet took {warm_fleet_ms} ms"
    );
    assert!(inventory_ms < 60_000.0, "inventory took {inventory_ms} ms");
}
