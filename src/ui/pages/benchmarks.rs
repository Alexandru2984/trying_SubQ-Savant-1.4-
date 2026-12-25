//! Benchmark laboratory and result comparison pages.

use super::*;

impl HardwareScopeApp {
    pub(crate) fn page_benchmarks(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let running = self.benchmark.running;
        let workload = self.benchmark.workload;
        let progress = self
            .benchmark
            .progress
            .load(std::sync::atomic::Ordering::Relaxed);
        let mut workload_chips = div().flex().flex_wrap().gap_2();
        for item in Workload::all() {
            workload_chips = workload_chips.child(chip(
                theme,
                self.tr(item.label_key()),
                workload == item,
                cx.listener(move |app, _, _, cx| {
                    app.benchmark.workload = item;
                    app.benchmark.storage_confirmed = false;
                    cx.notify();
                }),
            ));
        }
        let mut duration_chips = div().flex().gap_2();
        for seconds in [1u64, 5, 10, 30] {
            duration_chips = duration_chips.child(chip(
                theme,
                format!("{seconds}s"),
                self.benchmark.duration_s == seconds,
                cx.listener(move |app, _, _, cx| {
                    app.benchmark.duration_s = seconds;
                    cx.notify();
                }),
            ));
        }
        let mut thread_chips = div().flex().gap_2();
        let max_threads = std::thread::available_parallelism()
            .map(|v| v.get())
            .unwrap_or(4)
            .min(8);
        for threads in [1usize, 2, 4, 8] {
            if threads > max_threads && threads != 1 {
                continue;
            }
            thread_chips = thread_chips.child(chip(
                theme,
                format!("{threads}T"),
                self.benchmark.threads == threads,
                cx.listener(move |app, _, _, cx| {
                    app.benchmark.threads = threads;
                    cx.notify();
                }),
            ));
        }
        let mut file_chips = div().flex().gap_2();
        for megabytes in [16u64, 64, 256] {
            file_chips = file_chips.child(chip(
                theme,
                format!("{megabytes} MiB"),
                self.benchmark.file_mb == megabytes,
                cx.listener(move |app, _, _, cx| {
                    app.benchmark.file_mb = megabytes;
                    cx.notify();
                }),
            ));
        }

        let storage_controls = workload.is_storage().then(|| {
            let destination = self.settings.benchmark_directory.clone();
            let info = destination
                .as_deref()
                .map(hardwarescope::destination::inspect);
            let mut container = div().flex().flex_col().gap_2().child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(section_title(
                        theme,
                        self.tr("destination.applies_benchmark"),
                    ))
                    .child(action_button(
                        theme,
                        self.tr("destination.choose"),
                        cx.listener(|app, _, _, cx| {
                            app.prompt_destination(DestinationKind::Benchmark, cx);
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .font_family(theme.mono_font.clone())
                            .text_size(px(10.5))
                            .text_color(theme.text_muted)
                            .child(
                                destination
                                    .as_ref()
                                    .map(|path| path.display().to_string())
                                    .unwrap_or_else(|| self.tr("destination.none").to_string()),
                            ),
                    ),
            );
            if let Some(info) = info {
                container = container.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_3()
                        .child(kv_value(
                            theme,
                            self.tr("destination.filesystem"),
                            info.filesystem
                                .clone()
                                .unwrap_or_else(|| self.tr("value.unavailable").into()),
                        ))
                        .child(kv_value(
                            theme,
                            self.tr("destination.mount"),
                            info.mount_point
                                .as_ref()
                                .map(|path| path.display().to_string())
                                .unwrap_or_else(|| self.tr("value.unavailable").into()),
                        ))
                        .child(kv_value(
                            theme,
                            self.tr("destination.device"),
                            info.device
                                .clone()
                                .unwrap_or_else(|| self.tr("value.unavailable").into()),
                        ))
                        .child(kv_value(
                            theme,
                            self.tr("destination.available"),
                            info.available_bytes
                                .map(|value| Unit::Bytes.format(value as f64))
                                .unwrap_or_else(|| self.tr("value.unavailable").into()),
                        )),
                );
                if info.memory_backed {
                    container = container.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.warning)
                            .child(self.tr("destination.warning_memory")),
                    );
                }
                if info.network_backed {
                    container = container.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.warning)
                            .child(self.tr("destination.warning_network")),
                    );
                }
            }
            container
        });

        let mut results = div().flex().flex_col().gap_3().child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(theme.text_faint)
                        .child(format!(
                            "{} {}",
                            self.benchmark.results.len(),
                            self.tr("word.saved")
                        )),
                )
                .child(div().flex_1())
                .child(chip(
                    theme,
                    "CSV",
                    false,
                    cx.listener(|app, _, _, cx| {
                        app.export_benchmarks(ReportFormat::Csv);
                        cx.notify();
                    }),
                ))
                .child(chip(
                    theme,
                    "JSON",
                    false,
                    cx.listener(|app, _, _, cx| {
                        app.export_benchmarks(ReportFormat::Json);
                        cx.notify();
                    }),
                ))
                .child(chip(
                    theme,
                    if app_delete_armed(self) {
                        self.tr("benchmarks.confirm_delete")
                    } else {
                        self.tr("benchmarks.delete_all")
                    },
                    app_delete_armed(self),
                    cx.listener(|app, _, _, cx| {
                        if app.view.benchmark_delete_armed {
                            app.view.benchmark_delete_armed = false;
                            app.clear_benchmark_history();
                        } else {
                            app.view.benchmark_delete_armed = true;
                        }
                        cx.notify();
                    }),
                )),
        );
        if self.benchmark.results.is_empty() {
            results = results.child(empty_state(theme, self.tr("benchmarks.no_results")));
        }
        for (index, result) in self.benchmark.results.iter().take(8).enumerate() {
            let mut rows = vec![
                (
                    "benchmarks.throughput",
                    result
                        .throughput_ops_per_sec
                        .map(|v| format!("{v:.0} {}/s", result.operation_unit))
                        .or_else(|| {
                            result
                                .throughput_bytes_per_sec
                                .map(|v| Unit::BytesPerSecond.format(v))
                        })
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    true,
                ),
                ("benchmarks.operations", result.operations.to_string(), true),
                (
                    "benchmarks.compression_ratio",
                    result
                        .compression_ratio
                        .map(|value| format!("{value:.3}"))
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    true,
                ),
                (
                    "benchmarks.decompression",
                    result
                        .decompression_bytes_per_sec
                        .map(|value| Unit::BytesPerSecond.format(value))
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    true,
                ),
                (
                    "benchmarks.latency",
                    result
                        .latency_ns
                        .map(|v| format!("{v:.1} ns"))
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    true,
                ),
                (
                    "benchmarks.duration",
                    format!("{} ms", result.duration_ms),
                    true,
                ),
                ("benchmarks.threads", result.threads.to_string(), true),
                (
                    "benchmarks.cpu_model",
                    result
                        .cpu_model
                        .clone()
                        .unwrap_or_else(|| self.tr("value.unavailable").into()),
                    false,
                ),
                ("benchmarks.app_version", result.app_version.clone(), true),
            ];
            if let Some(link) = &result.telemetry {
                rows.push((
                    "benchmarks.telemetry",
                    format!(
                        "#{} · {} .. {}",
                        link.session_id, link.start_ms, link.end_ms
                    ),
                    true,
                ));
            }
            results = results.child(
                panel(theme)
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(self.tr(result.workload.label_key())),
                            )
                            .child(badge(
                                theme,
                                if result.cancelled {
                                    self.tr("benchmarks.cancelled")
                                } else if result.error.is_some() {
                                    self.tr("benchmarks.failed")
                                } else {
                                    self.tr("benchmarks.completed")
                                },
                                if result.error.is_some() {
                                    theme.danger
                                } else if result.cancelled {
                                    theme.warning
                                } else {
                                    theme.success
                                },
                            ))
                            .child(tagged_chip(
                                theme,
                                self.tr("chip.compare"),
                                format!("compare-{index}"),
                                self.view.benchmark_compare.contains(&index),
                                cx.listener(move |app, _, _, cx| {
                                    app.toggle_benchmark_compare(index);
                                    cx.notify();
                                }),
                            ))
                            .child(tagged_chip(
                                theme,
                                self.tr("chip.investigate"),
                                format!("investigate-{index}"),
                                false,
                                cx.listener(move |app, _, _, cx| {
                                    app.open_benchmark_investigation(index);
                                    cx.notify();
                                }),
                            ))
                            .when(result.telemetry.is_some(), |this| {
                                this.child(tagged_chip(
                                    theme,
                                    self.tr("chip.windows"),
                                    format!("benchmark-window-{index}"),
                                    false,
                                    cx.listener(move |app, _, _, cx| {
                                        app.open_benchmark_investigation(index);
                                        cx.notify();
                                    }),
                                ))
                            }),
                    )
                    .child(self.kv_panel_inner(theme, rows))
                    .when(!result.sweep.is_empty(), |this| {
                        this.child(section_title(
                            theme,
                            self.tr("benchmarks.memory_latency_sweep"),
                        ))
                        .child({
                            let mut table = div().flex().flex_col();
                            for point in &result.sweep {
                                table = table.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_3()
                                        .py_0p5()
                                        .text_size(px(9.5))
                                        .font_family(theme.mono_font.clone())
                                        .text_color(theme.text_faint)
                                        .child(div().w(px(110.0)).child(
                                            Unit::Bytes.format(point.working_set_bytes as f64),
                                        ))
                                        .child(
                                            div()
                                                .w(px(110.0))
                                                .text_color(theme.text_muted)
                                                .child(format!("{:.1} ns", point.latency_ns)),
                                        )
                                        .child(div().child(format!(
                                            "{} {} · {} {}",
                                            point.accesses,
                                            self.tr("word.accesses"),
                                            Unit::Bytes.format(point.allocated_bytes as f64),
                                            self.tr("word.allocated")
                                        ))),
                                );
                            }
                            table
                        })
                    })
                    .when_some(result.error.clone(), |this, error| {
                        this.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(theme.danger)
                                .child(error),
                        )
                    })
                    .when(!result.notes.is_empty(), |this| {
                        this.child(
                            div()
                                .text_size(px(10.0))
                                .text_color(theme.text_faint)
                                .child(result.notes.join(" · ")),
                        )
                    }),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(page_header(
                theme,
                self.tr("nav.benchmarks"),
                self.tr("benchmarks.explicit_note"),
            ))
            .child(self.benchmark_comparison_panel(theme, cx))
            .child(
                panel(theme)
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(section_title(theme, self.tr("benchmarks.workload")))
                    .child(workload_chips)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap_2()
                            .child(section_title(theme, self.tr("benchmarks.duration")))
                            .child(duration_chips)
                            .child(div().w(px(10.0)))
                            .child(section_title(theme, self.tr("benchmarks.threads")))
                            .child(thread_chips),
                    )
                    .when_some(storage_controls, |this, controls| this.child(controls))
                    .child(tagged_chip(
                        theme,
                        self.tr("chip.gpu_transfer"),
                        "gpu-transfer",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.run_gpu_transfer();
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        self.tr("chip.correlate_telemetry"),
                        "correlate-telemetry",
                        self.benchmark.correlate_telemetry,
                        cx.listener(|app, _, _, cx| {
                            app.benchmark.correlate_telemetry = !app.benchmark.correlate_telemetry;
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        self.tr("chip.warm_up"),
                        "bench-warmup",
                        self.benchmark.warm_up,
                        cx.listener(|app, _, _, cx| {
                            app.benchmark.warm_up = !app.benchmark.warm_up;
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        format!(
                            "{} x{}",
                            self.tr("benchmarks.repeat"),
                            self.benchmark.repeats
                        ),
                        "bench-repeat",
                        self.benchmark.repeats > 1,
                        cx.listener(|app, _, _, cx| {
                            app.benchmark.repeats = match app.benchmark.repeats {
                                1 => 3,
                                3 => 5,
                                _ => 1,
                            };
                            cx.notify();
                        }),
                    ))
                    .when(workload.is_gpu(), |this| {
                        this.child(tagged_chip(
                            theme,
                            if self.benchmark.gpu_software {
                                self.tr("chip.gpu_software")
                            } else {
                                self.tr("chip.gpu_physical")
                            },
                            "gpu-adapter",
                            self.benchmark.gpu_software,
                            cx.listener(|app, _, _, cx| {
                                app.benchmark.gpu_software = !app.benchmark.gpu_software;
                                cx.notify();
                            }),
                        ))
                    })
                    .when(workload.is_storage(), |this| {
                        this.child(
                            div()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap_2()
                                .child(chip(
                                    theme,
                                    if self.benchmark.storage_confirmed {
                                        self.tr("destination.confirmed")
                                    } else {
                                        self.tr("destination.confirm")
                                    },
                                    self.benchmark.storage_confirmed,
                                    cx.listener(|app, _, _, cx| {
                                        app.benchmark.storage_confirmed =
                                            !app.benchmark.storage_confirmed;
                                        cx.notify();
                                    }),
                                ))
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(theme.text_faint)
                                        .child(tagged_chip(
                                            theme,
                                            self.tr("chip.direct_io"),
                                            "bench-direct-io",
                                            self.benchmark.direct_io,
                                            cx.listener(|app, _, _, cx| {
                                                app.benchmark.direct_io = !app.benchmark.direct_io;
                                                cx.notify();
                                            }),
                                        ))
                                        .child(format!(
                                            "{}: {}",
                                            self.tr("destination.estimated_write"),
                                            Unit::Bytes.format(
                                                (self.benchmark.file_mb * 2 * 1024 * 1024) as f64
                                            )
                                        )),
                                )
                                .child(file_chips),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(if running {
                                action_button(
                                    theme,
                                    self.tr("benchmarks.cancel"),
                                    cx.listener(|app, _, _, cx| {
                                        app.cancel_benchmark();
                                        cx.notify();
                                    }),
                                )
                                .into_any_element()
                            } else {
                                primary_button(
                                    theme,
                                    self.tr("benchmarks.run"),
                                    cx.listener(|app, _, _, cx| {
                                        app.start_benchmark();
                                        cx.notify();
                                    }),
                                )
                                .into_any_element()
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(div().flex_1().child(bar(
                                        theme,
                                        Some(progress as f64 / 100.0),
                                        theme.accent,
                                    )))
                                    .child(
                                        div()
                                            .font_family(theme.mono_font.clone())
                                            .text_size(px(10.0))
                                            .text_color(theme.text_faint)
                                            .child(format!("{progress} %")),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.text_faint)
                            .child(self.tr("benchmarks.safety_note")),
                    ),
            )
            .child(self.benchmark_suite_panel(theme, cx))
            .child(self.panel_with(theme, "benchmarks.results", None, results))
            .child(self.efficiency_comparison_panel(theme, cx))
    }

    pub(crate) fn benchmark_suite_panel(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selected = self.settings.selected_suite;
        let mut chips = div().flex().flex_wrap().gap_2();
        for (index, suite) in self.settings.benchmark_suites.iter().take(8).enumerate() {
            chips = chips.child(tagged_chip(
                theme,
                suite.name.clone(),
                format!("suite-{index}"),
                index == selected,
                cx.listener(move |app, _, _, cx| {
                    app.select_suite(index);
                    cx.notify();
                }),
            ));
        }
        let summary = self
            .settings
            .benchmark_suites
            .get(selected)
            .map(|suite| {
                format!(
                    "{} {}: {}",
                    suite.steps.len(),
                    self.tr("word.steps"),
                    suite
                        .steps
                        .iter()
                        .map(|step| format!(
                            "{} {}s/{}T",
                            step.workload.as_str(),
                            step.duration_s,
                            step.threads
                        ))
                        .collect::<Vec<_>>()
                        .join(" · ")
                )
            })
            .unwrap_or_default();
        panel(theme)
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(card_header(theme, "benchmarks.suites", None))
                    .child(action_button(
                        theme,
                        self.tr("benchmarks.save_suite"),
                        cx.listener(|app, _, _, cx| {
                            app.save_current_suite();
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        self.tr("chip.duplicate"),
                        "suite-dup",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.duplicate_suite();
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        self.tr("chip.delete"),
                        "suite-del",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.delete_suite();
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        "SCALING 1/2/4",
                        "suite-scaling",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.create_scaling_suite();
                            cx.notify();
                        }),
                    ))
                    .child(tagged_chip(
                        theme,
                        "REPEAT x3",
                        "suite-repeat",
                        false,
                        cx.listener(|app, _, _, cx| {
                            app.repeat_suite();
                            cx.notify();
                        }),
                    ))
                    .child(div().flex_1())
                    .child(if self.suite_running {
                        tagged_chip(
                            theme,
                            self.tr("benchmarks.cancel_suite"),
                            "suite-cancel",
                            true,
                            cx.listener(|app, _, _, cx| {
                                app.cancel_suite();
                                cx.notify();
                            }),
                        )
                        .into_any_element()
                    } else {
                        tagged_chip(
                            theme,
                            self.tr("benchmarks.run_suite"),
                            "suite-run",
                            false,
                            cx.listener(|app, _, _, cx| {
                                app.run_suite();
                                cx.notify();
                            }),
                        )
                        .into_any_element()
                    }),
            )
            .child(chips)
            .child(
                div()
                    .text_size(px(10.0))
                    .text_color(theme.text_faint)
                    .child(summary),
            )
            .child({
                let mut table = div().flex().flex_col().gap_1();
                for (key, stats) in self.variability_summary() {
                    table = table.child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap_3()
                            .text_size(px(9.0))
                            .font_family(theme.mono_font.clone())
                            .text_color(theme.text_faint)
                            .child(div().w(px(240.0)).min_w_0().text_ellipsis().child(key))
                            .child(div().child(format!(
                                "n={} mean={:.1} ± {:.1} ({:.0}%) p95={:.1}",
                                stats.samples,
                                stats.mean,
                                stats.stddev,
                                stats.coefficient_of_variation * 100.0,
                                stats.p95
                            ))),
                    );
                }
                table
            })
            .when_some(self.gpu_transfer_result.clone(), |this, result| {
                this.child(
                    div()
                        .text_size(px(9.5))
                        .font_family(theme.mono_font.clone())
                        .text_color(theme.text_muted)
                        .child(result),
                )
            })
            .child({
                let mut table = div().flex().flex_col().gap_1();
                for (workload, points) in self.scaling_summary() {
                    let maximum = points
                        .iter()
                        .map(|(_, throughput, _, _)| *throughput)
                        .fold(0.0, f64::max)
                        .max(1.0);
                    let mut rows = div().flex().flex_col().gap_1();
                    for (threads, throughput, relative, efficiency) in points {
                        rows = rows.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_size(px(9.0))
                                .font_family(theme.mono_font.clone())
                                .text_color(theme.text_faint)
                                .child(div().w(px(56.0)).child(format!("{threads}T")))
                                .child(div().w(px(150.0)).child(bar(
                                    theme,
                                    Some(throughput / maximum),
                                    theme.chart_cpu,
                                )))
                                .child(div().w(px(90.0)).child(format!("{throughput:.0}/s")))
                                .child(div().child(format!(
                                    "×{:.2} · {:.0}%",
                                    relative.unwrap_or(0.0),
                                    efficiency.unwrap_or(0.0) * 100.0
                                ))),
                        );
                    }
                    table = table.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(9.5))
                                    .text_color(theme.text_muted)
                                    .child(workload),
                            )
                            .child(rows),
                    );
                }
                table
            })
    }

    pub(crate) fn benchmark_comparison_panel(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut body = div().flex().flex_col().gap_2();
        let mut selection = div().flex().flex_wrap().gap_2();
        for (index, result) in self.benchmark.results.iter().take(8).enumerate() {
            selection = selection.child(tagged_chip(
                theme,
                format!("#{index} {}", result.workload.as_str()),
                format!("cmp-{index}"),
                self.view.benchmark_compare.contains(&index),
                cx.listener(move |app, _, _, cx| {
                    app.toggle_benchmark_compare(index);
                    cx.notify();
                }),
            ));
        }
        body = body.child(selection);
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(tagged_chip(
                    theme,
                    "CSV",
                    "cmp-export-csv",
                    false,
                    cx.listener(|app, _, _, cx| {
                        app.export_benchmark_comparison(ReportFormat::Csv);
                        cx.notify();
                    }),
                ))
                .child(tagged_chip(
                    theme,
                    "JSON",
                    "cmp-export-json",
                    false,
                    cx.listener(|app, _, _, cx| {
                        app.export_benchmark_comparison(ReportFormat::Json);
                        cx.notify();
                    }),
                ))
                .child(tagged_chip(
                    theme,
                    "HTML",
                    "cmp-export-html",
                    false,
                    cx.listener(|app, _, _, cx| {
                        app.export_benchmark_comparison(ReportFormat::Html);
                        cx.notify();
                    }),
                ))
                .child(tagged_chip(
                    theme,
                    "TEXT",
                    "cmp-export-text",
                    false,
                    cx.listener(|app, _, _, cx| {
                        app.export_benchmark_comparison(ReportFormat::Text);
                        cx.notify();
                    }),
                )),
        );
        if self.view.benchmark_compare.len() == 2 {
            let a = &self.benchmark.results[self.view.benchmark_compare[0]];
            let b = &self.benchmark.results[self.view.benchmark_compare[1]];
            let describe = |result: &BenchmarkResult| {
                format!(
                    "{} · {}T · {}",
                    result.workload.as_str(),
                    result.threads,
                    result
                        .throughput_ops_per_sec
                        .map(|value| format!("{value:.1} {}/s", result.operation_unit))
                        .or_else(|| result
                            .throughput_bytes_per_sec
                            .map(|value| Unit::BytesPerSecond.format(value)))
                        .unwrap_or_else(|| self.tr("value.unavailable").to_string())
                )
            };
            body = body.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_3()
                    .child(kv_value(theme, "A", describe(a)))
                    .child(kv_value(theme, "B", describe(b))),
            );
            match (comparable_run(a), comparable_run(b)) {
                (Some(first), Some(second)) => match compare_runs(&first, &second) {
                    Ok(comparison) => {
                        body = body.child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_3()
                                .child(kv_value(
                                    theme,
                                    "relative",
                                    format!("×{:.3}", comparison.relative),
                                ))
                                .child(kv_value(
                                    theme,
                                    "difference",
                                    format!("{:+.1} %", comparison.percent),
                                )),
                        );
                    }
                    Err(reason) => {
                        body = body.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(theme.warning)
                                .child(self.tr(reason.label_key())),
                        );
                    }
                },
                _ => {
                    body = body.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.warning)
                            .child(self.tr("benchmarks.incompatible.missing")),
                    );
                }
            }
        } else {
            body = body.child(
                div()
                    .text_size(px(10.0))
                    .text_color(theme.text_faint)
                    .child(self.tr("benchmarks.select_two_results")),
            );
        }
        panel(theme)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title(theme, self.tr("benchmarks.comparison")))
            .child(body)
    }

    // ------------------------------------------------------------------ History
    /// Efficiency Comparison workspace over stored benchmark runs.
    ///
    /// Energy is not stored with benchmark results yet, so the panel shows the
    /// explicit missing prerequisite instead of inventing consumption.
    fn efficiency_comparison_panel(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        use crate::ui::charts::{ChartSeries, interactive_chart};
        use hardwarescope::efficiency::{compare_efficiency, efficiency};

        let mut body = div().flex().flex_col().gap_2();
        if self.benchmark.results.len() < 2 {
            body = body.child(empty_state(theme, self.tr("efficiency.empty")));
        } else {
            let baseline = &self.benchmark.results[1];
            let candidate = &self.benchmark.results[0];
            let baseline_efficiency =
                efficiency(Some(baseline.operations), None, Some(baseline.duration_ms));
            let candidate_efficiency = efficiency(
                Some(candidate.operations),
                None,
                Some(candidate.duration_ms),
            );
            let comparison = compare_efficiency(&baseline_efficiency, &candidate_efficiency);
            body = body.child(
                div()
                    .text_size(px(9.5))
                    .font_family(theme.mono_font.clone())
                    .text_color(theme.text_faint)
                    .child(SharedString::from(format!(
                        "{} vs {} · {} {} · {} {} · {} {} · {} {}",
                        baseline.workload.as_str(),
                        candidate.workload.as_str(),
                        self.tr("benchmarks.compare.baseline"),
                        baseline_efficiency
                            .throughput_ops_per_sec
                            .map(|v| format!("{v:.1} ops/s"))
                            .unwrap_or_else(|| "-".into()),
                        self.tr("benchmarks.compare.candidate"),
                        candidate_efficiency
                            .throughput_ops_per_sec
                            .map(|v| format!("{v:.1} ops/s"))
                            .unwrap_or_else(|| "-".into()),
                        self.tr("profiles.detail.compatible"),
                        self.tr(if comparison.compatible {
                            "common.yes"
                        } else {
                            "common.no"
                        }),
                        self.tr("fleet.count.missing"),
                        comparison.missing.join(",")
                    ))),
            );
            for limitation in &comparison.limitations {
                body = body.child(
                    div()
                        .text_size(px(9.5))
                        .text_color(theme.text_faint)
                        .child(SharedString::from(limitation.clone())),
                );
            }
        }
        let points: Vec<hardwarescope::history::SeriesPoint> = self
            .benchmark
            .results
            .iter()
            .rev()
            .filter_map(|result| {
                result
                    .throughput_ops_per_sec
                    .map(|value| hardwarescope::history::SeriesPoint {
                        at_ms: result.started_at_ms,
                        value: Some(value),
                    })
            })
            .collect();
        if !points.is_empty() {
            let entity = cx.entity();
            let on_event = move |event, _window: &mut gpui::Window, cx: &mut gpui::App| {
                entity.update(cx, |app, cx| {
                    app.handle_chart_event("efficiency-comparison", event);
                    cx.notify();
                });
            };
            body = body.child(interactive_chart(
                theme,
                "efficiency-comparison-chart",
                vec![ChartSeries::new(
                    "throughput",
                    points,
                    theme.accent,
                    Unit::Count,
                )],
                130.0,
                self.view.chart_state("efficiency-comparison"),
                on_event,
            ));
        }
        panel(theme)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title(theme, self.tr("efficiency.title")))
            .child(body)
    }
}
