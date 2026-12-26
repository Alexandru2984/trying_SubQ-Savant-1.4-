use super::*;
use gpui::{Modifiers, TestAppContext};
use hardwarescope::model::snapshot::{SensorCategory, SensorReading};
use hardwarescope::model::{Availability, Unit};

fn sensor(id: &str, chip: &str, label: &str, value: Option<f64>) -> SensorReading {
    SensorReading {
        id: id.to_string(),
        chip: chip.to_string(),
        device: None,
        label: label.to_string(),
        category: SensorCategory::Temperature,
        unit: Unit::Celsius,
        availability: if value.is_some() {
            Availability::Available
        } else {
            Availability::Unsupported
        },
        value,
        source: "fixture".to_string(),
        timestamp_ms: 0,
    }
}

fn snapshot_with_sensors() -> Snapshot {
    Snapshot {
        sensors: vec![
            sensor("a", "coretemp", "Package id 0", Some(40.0)),
            sensor("b", "nvme", "Composite", Some(30.0)),
        ],
        ..Snapshot::default()
    }
}

fn test_app(
    settings: Settings,
    snapshot: Snapshot,
    cx: &mut gpui::Context<HardwareScopeApp>,
) -> HardwareScopeApp {
    test_app_with_inventory(settings, Inventory::default(), snapshot, cx)
}

fn test_app_with_inventory(
    settings: Settings,
    inventory: Inventory,
    snapshot: Snapshot,
    cx: &mut gpui::Context<HardwareScopeApp>,
) -> HardwareScopeApp {
    cx.set_app_identity("dev.hardwarescope.HardwareScope", "HardwareScope");
    let available = cx.text_system().all_font_names();
    let ui_font = pick_font(&available, &["DejaVu Sans"], "DejaVu Sans");
    let mono_font = pick_font(&available, &["DejaVu Sans Mono"], "DejaVu Sans Mono");
    let mut theme = Theme::resolved(settings.theme.resolve(true), settings.language);
    theme.ui_font = ui_font.clone();
    theme.mono_font = mono_font.clone();
    let topology = hardwarescope::topology::build(&inventory, &snapshot);
    let fleet = super::fleet::FleetUi::new(settings.fleet_database_path.clone());
    HardwareScopeApp {
        view: ViewState::from_settings(&settings),
        settings,
        inventory,
        snapshot,
        engine: None,
        histories: HashMap::new(),
        sensor_stats: HashMap::new(),
        alert_engine: AlertEngine::new(),
        diagnostics: DiagnosticEngine::new(),
        anomaly_monitor: hardwarescope::anomaly::AnomalyMonitor::new(8),
        context_tracker: hardwarescope::baseline::ContextTracker::new(),
        incident_store: hardwarescope::incident::IncidentStore::new(8),
        investigation: InvestigationUi::new(cx.focus_handle()),
        topology,
        topology_at_ms: 0,
        topology_history: Vec::new(),
        health_profile: None,
        health_ui: HealthUi::new(),
        timeline: hardwarescope::analytics::Timeline::new(10),
        active_correlations: std::collections::HashSet::new(),
        process_history: Default::default(),
        alert_events: Vec::new(),
        storage: None,
        sessions: Vec::new(),
        saved_snapshots: Vec::new(),
        snapshot_selection: Vec::new(),
        snapshot_comparison: None,
        snapshot_delete_armed: None,
        session_delete_armed: None,
        delete_after_export: None,
        recording: None,
        recording_status: RecordingStatus::default(),
        profile_owned: false,
        _profile_lock: None,
        benchmark: BenchmarkUi::new(),
        suite_running: false,
        suite_queue: std::collections::VecDeque::new(),
        minimize_to_tray: false,
        shutdown_errors: Vec::new(),
        selected_process: None,
        cgroup_info: None,
        soak_max_update_ms: 0.0,
        soak_max_overshoot_ms: 0.0,
        tray_started: false,
        tray_receiver: None,
        smart: HashMap::new(),
        smart_pending: None,
        smart_cancel: Arc::new(AtomicBool::new(false)),
        inventory_pending: None,
        inventory_handle: None,
        hotplug: None,
        history_cancel: Arc::new(AtomicBool::new(false)),
        last_inventory_refresh: std::time::Instant::now(),
        settings_path: std::env::temp_dir().join(format!(
            "hardwarescope-gpui-test-{}.json",
            std::process::id()
        )),
        analysis: RecordingAnalysis::default(),
        retention_preview: None,
        retention_armed: false,
        history_pending: None,
        database_path: std::env::temp_dir().join("hardwarescope-gpui-test.sqlite3"),
        profile_path: std::env::temp_dir().join("hardwarescope-gpui-test-profile"),
        report: ReportUi::new(),
        fleet,
        firmware: super::firmware::FirmwareUi::default(),
        profiles: super::profiles::ProfilesUi::default(),
        trends: super::trends::TrendsUi::default(),
        comparison: super::comparison::ComparisonUi::default(),
        energy: super::energy::EnergyUi::default(),
        battery: super::battery::BatteryUi::default(),
        theme,
        system_prefers_dark: true,
        focus_handle: cx.focus_handle(),
        status_message: String::new(),
        pending_job: None,
        export_progress: None,
        export_total: 0,
        gpu_transfer_result: None,
        search_layout: Default::default(),
        search_bounds: Default::default(),
        export_cancel: None,
        export_handle: None,
        started_at: std::time::Instant::now(),
        reported_first_sample: true,
        ui_font,
        mono_font,
    }
}

fn click(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("selector {selector} not found"));
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
async fn navigation_click_changes_page(cx: &mut TestAppContext) {
    let (app, cx) =
        cx.add_window_view(|_, cx| test_app(Settings::default(), Snapshot::default(), cx));
    click(cx, "nav-SNS");
    assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Sensors);
    click(cx, "nav-SSD");
    assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Storage);
    click(cx, "nav-SET");
    assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Settings);
}

#[gpui::test]
async fn fleet_navigation_opens_fleet_workspace(cx: &mut TestAppContext) {
    let settings = Settings::default();
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "nav-FLT");
    assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Fleet);
    // With no collector database configured the page reports this
    // explicitly instead of showing fabricated hosts.
    assert!(app.read_with(cx, |app, _| app.fleet.error.is_some()));
    assert!(app.read_with(cx, |app, _| app.fleet.hosts.is_empty()));
}

#[gpui::test]
async fn fleet_remote_investigation_workflow(cx: &mut TestAppContext) {
    use hardwarescope::fleet::protocol::{HostRegistration, MetricSample, TelemetryBatch};
    use hardwarescope::fleet::storage::FleetStorage;
    use std::collections::BTreeMap;

    const HOST: &str = "h_56565656565656565656565656565656";
    let directory = tempfile::TempDir::new().unwrap();
    let database = directory.path().join("fleet.db");
    let now = hardwarescope::fleet::protocol::now_ms();
    {
        let storage = FleetStorage::open(&database).unwrap();
        storage
            .upsert_host(
                &HostRegistration {
                    display_name: "remote-1".into(),
                    group: "prod".into(),
                    ..Default::default()
                },
                HOST,
                1,
                now.saturating_sub(10_000),
            )
            .unwrap();
        for index in 0..5u64 {
            let timestamp = now.saturating_sub(5_000) + index * 1_000;
            storage
                .ingest_batch(
                    &TelemetryBatch {
                        batch_id: format!("b_{index}"),
                        host_id: HOST.into(),
                        agent_instance_id: "i_1".into(),
                        session_id: "s_1".into(),
                        boot_id: "boot-1".into(),
                        sequence: index + 1,
                        collected_at_ms: timestamp,
                        samples: vec![
                            MetricSample {
                                metric: "cpu.utilization".into(),
                                device: None,
                                labels: BTreeMap::new(),
                                unit: "percent".into(),
                                value: Some(10.0 + index as f64),
                                availability: Availability::Available,
                                source: "test".into(),
                                timestamp_ms: timestamp,
                            },
                            MetricSample {
                                metric: "gpu.power_watts".into(),
                                device: Some("card0".into()),
                                labels: BTreeMap::new(),
                                unit: "watts".into(),
                                value: Some(20.0 + index as f64),
                                availability: Availability::Available,
                                source: "test".into(),
                                timestamp_ms: timestamp,
                            },
                            MetricSample {
                                metric: "power.average_watts".into(),
                                device: Some("intel-rapl:0".into()),
                                labels: BTreeMap::new(),
                                unit: "watts".into(),
                                value: None,
                                availability: Availability::PermissionRestricted,
                                source: "test".into(),
                                timestamp_ms: timestamp,
                            },
                        ],
                        events: vec![hardwarescope::fleet::protocol::HostEvent {
                            kind: "test_event".into(),
                            severity: hardwarescope::fleet::protocol::EventSeverity::Info,
                            timestamp_ms: timestamp,
                            device: None,
                            message: format!("event {index}"),
                            details: BTreeMap::new(),
                        }],
                        anomalies: Vec::new(),
                        collector_health: Vec::new(),
                        containers: Vec::new(),
                        services: Vec::new(),
                        service_checks: Vec::new(),
                    },
                    "hash",
                    timestamp + 1,
                )
                .unwrap();
        }
    }
    let settings = Settings {
        fleet_database_path: Some(database),
        export_directory: Some(directory.path().to_path_buf()),
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "nav-FLT");
    click(cx, "fleet-host-0");
    // Only measured power is shown; a source without permission says so.
    assert_eq!(
        app.read_with(cx, |app, _| app.fleet_power_text()),
        "GPU card0: 24.00 W · CPU intel-rapl:0: Permission restricted"
    );
    // The host detail distinguishes contact from telemetry and classifies the
    // age against the stale window using the loaded snapshot time.
    let (last_telemetry, loaded_at) = app.read_with(cx, |app, _| {
        (
            app.fleet
                .selected_summary()
                .and_then(|summary| summary.host.last_telemetry_ms),
            app.fleet.loaded_at_ms,
        )
    });
    assert!(last_telemetry.is_some(), "telemetry timestamp is visible");
    assert!(loaded_at > 0, "a real load timestamp is stored");
    assert_eq!(
        super::fleet::data_freshness(loaded_at, last_telemetry, 60_000).1,
        super::fleet::DataFreshness::Fresh
    );
    click(cx, "fleet-workload-1");
    click(cx, "fleet-duration-1");
    click(cx, "fleet-threads-1");
    assert_eq!(app.read_with(cx, |app, _| app.fleet.benchmark_workload), 1);
    assert_eq!(app.read_with(cx, |app, _| app.fleet.benchmark_duration), 1);
    assert_eq!(app.read_with(cx, |app, _| app.fleet.benchmark_threads), 1);
    click(cx, "fleet-benchmark-submit");
    assert!(app.read_with(cx, |app, _| {
        app.fleet
            .management_message
            .as_deref()
            .unwrap_or("")
            .contains("not configured")
    }));
    click(cx, "fleet-investigate");
    assert!(app.read_with(cx, |app, _| app.fleet.investigation.is_some()));
    assert_eq!(
        app.read_with(cx, |app, _| app
            .fleet
            .investigation
            .as_ref()
            .unwrap()
            .metric
            .clone()),
        Some("cpu.utilization".into())
    );
    // Deeper anchor/replay/export interactions are covered by the
    // app::fleet unit tests, which do not depend on element visibility.
}

#[gpui::test]
async fn profiles_navigation_opens_workspace(cx: &mut TestAppContext) {
    let settings = Settings::default();
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "nav-PRF");
    assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Profiles);
    // The database query runs on a worker thread; the page shows an explicit
    // state rather than fabricated profiles.
    assert!(app.read_with(cx, |app, _| matches!(
        app.profiles.query.state,
        super::query::QueryState::Loading
            | super::query::QueryState::Idle
            | super::query::QueryState::Failed(_)
            | super::query::QueryState::Empty
    )));
}

#[gpui::test]
async fn trends_navigation_opens_workspace(cx: &mut TestAppContext) {
    let settings = Settings::default();
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "nav-TRD");
    assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Trends);
    // The bounded query runs on a worker thread; the page never fabricates
    // trend data while it is pending or unavailable.
    assert!(app.read_with(cx, |app, _| matches!(
        app.trends.query.state,
        super::query::QueryState::Loading
            | super::query::QueryState::Idle
            | super::query::QueryState::Failed(_)
            | super::query::QueryState::Empty
    )));
}

#[gpui::test]
async fn comparison_navigation_opens_workspace(cx: &mut TestAppContext) {
    let settings = Settings::default();
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "nav-CMP");
    assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Comparison);
    assert!(app.read_with(cx, |app, _| matches!(
        app.comparison.query.state,
        super::query::QueryState::Loading
            | super::query::QueryState::Idle
            | super::query::QueryState::Failed(_)
            | super::query::QueryState::Empty
    )));
}

#[gpui::test]
async fn diagnostic_findings_can_be_recorded_as_incident_events(cx: &mut TestAppContext) {
    use hardwarescope::profile::{
        BehavioralProfile, PowerContext, ProfileKey, ProfileObservation, WorkloadContext,
    };

    let settings = Settings::default();
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    let key = ProfileKey::new(
        "cpu:package:0",
        "cpu.temperature",
        "celsius",
        WorkloadContext::CpuHeavy,
        PowerContext::Ac,
    );
    let observations = |base: f64, revision: u64| -> Vec<ProfileObservation> {
        (0..60)
            .map(|index| {
                ProfileObservation::new(
                    revision * 60_000 + index * 1_000,
                    Some(base + (index % 5) as f64),
                )
            })
            .collect()
    };
    let baseline = BehavioralProfile::build(key.clone(), &observations(50.0, 0), None);
    let candidate = BehavioralProfile::build(key.clone(), &observations(80.0, 1), Some(&baseline));
    let trend =
        hardwarescope::trends::build_trend(&key, &[baseline.clone(), candidate.clone()], None);
    app.update(cx, |app, _| {
        app.profiles.data.entries = vec![super::profiles::ProfileEntry {
            key,
            latest: candidate,
            previous: Some(baseline),
            trend,
        }];
        let count = app.record_diagnostic_findings();
        assert!(count > 0, "the thermal finding is recorded");
        assert!(!app.incident_store.incidents().is_empty());
        assert!(
            app.incident_store
                .incidents()
                .iter()
                .any(|incident| incident.events.iter().any(|event| {
                    event.category == hardwarescope::incident::EventCategory::Diagnostic
                }))
        );
        // The merged timeline used by the Diagnostics panel contains the boot
        // event, adapted incident events, findings and profile revisions.
        let timeline = app.diagnostic_timeline();
        use hardwarescope::system_events::TimelineKind;
        assert!(timeline.count(TimelineKind::SystemEvent) >= 1);
        assert!(timeline.count(TimelineKind::DiagnosticFinding) >= 1);
        assert!(timeline.count(TimelineKind::ProfileRevision) >= 2);
        assert!(
            timeline
                .entries
                .windows(2)
                .all(|pair| pair[0].at_ms <= pair[1].at_ms)
        );
    });
}

#[gpui::test]
async fn profile_and_comparison_workspaces_render_with_interactive_charts(cx: &mut TestAppContext) {
    use crate::ui::charts::{ChartEvent, TimeRange};
    use hardwarescope::profile::{
        BehavioralProfile, PowerContext, ProfileKey, ProfileObservation, WorkloadContext,
    };
    use hardwarescope::trends::build_trend;

    let settings = Settings::default();
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    let key = ProfileKey::new(
        "cpu:package:0",
        "cpu.temperature",
        "celsius",
        WorkloadContext::CpuHeavy,
        PowerContext::Ac,
    );
    let observations = |base: f64, revision: u64| -> Vec<ProfileObservation> {
        (0..60)
            .map(|index| {
                ProfileObservation::new(
                    revision * 60_000 + index * 1_000,
                    Some(base + (index % 5) as f64),
                )
            })
            .collect()
    };
    let baseline = BehavioralProfile::build(key.clone(), &observations(50.0, 0), None);
    let candidate = BehavioralProfile::build(key.clone(), &observations(80.0, 1), Some(&baseline));
    let trend = build_trend(&key, &[baseline.clone(), candidate.clone()], None);
    app.update(cx, |app, _| {
        app.profiles.data.entries = vec![super::profiles::ProfileEntry {
            key: key.clone(),
            latest: candidate.clone(),
            previous: Some(baseline.clone()),
            trend,
        }];
        app.profiles.selected = Some(key.clone());
        app.profiles.query.state = super::query::QueryState::Ready;
        app.comparison.data.profiles = vec![super::comparison::ComparisonEntry {
            key: key.clone(),
            baseline: baseline.clone(),
            candidate: candidate.clone(),
            comparison: baseline.compare(&candidate),
        }];
        app.comparison.selected = Some(key.clone());
        app.comparison.query.state = super::query::QueryState::Ready;
    });

    click(cx, "nav-PRF");
    assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Profiles);
    cx.run_until_parked();
    app.update(cx, |app, _| {
        app.handle_chart_event(
            "profiles-detail",
            ChartEvent::ZoomIn {
                full: TimeRange::new(0, 120_000),
            },
        );
        assert!(app.view.chart_state("profiles-detail").zoom.is_some());
    });

    click(cx, "nav-CMP");
    assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Comparison);
    cx.run_until_parked();
    app.update(cx, |app, _| {
        app.handle_chart_event(
            "comparison-detail",
            ChartEvent::ZoomIn {
                full: TimeRange::new(0, 120_000),
            },
        );
        assert!(app.view.chart_state("comparison-detail").zoom.is_some());
    });
}

#[gpui::test]
async fn diagnostics_and_topology_workspaces_render_with_interactive_charts(
    cx: &mut TestAppContext,
) {
    use crate::ui::charts::{ChartEvent, TimeRange};
    use hardwarescope::storage::ConfigurationSnapshotRow;

    let settings = Settings::default();
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    let base = hardwarescope::model::unix_millis();
    app.update(cx, |app, _| {
        for (index, value) in [10.0, 20.0, 30.0].into_iter().enumerate() {
            app.push_history("cpu.usage.total", base + index as u64 * 1_000, Some(value));
            app.push_history(
                "memory.pressure.some",
                base + index as u64 * 1_000,
                Some(1.0),
            );
        }
        app.topology_history = vec![
            ConfigurationSnapshotRow {
                id: 1,
                observed_at_ms: base,
                app_version: "test".into(),
                format_version: 1,
                digest: "a".repeat(64),
                component_count: 10,
            },
            ConfigurationSnapshotRow {
                id: 2,
                observed_at_ms: base + 60_000,
                app_version: "test".into(),
                format_version: 1,
                digest: "b".repeat(64),
                component_count: 12,
            },
        ];
    });

    click(cx, "nav-DIA");
    assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Diagnostics);
    cx.run_until_parked();
    app.update(cx, |app, _| {
        app.handle_chart_event(
            "diagnostics-live",
            ChartEvent::ZoomIn {
                full: TimeRange::new(base, base + 60_000),
            },
        );
        assert!(app.view.chart_state("diagnostics-live").zoom.is_some());
    });

    click(cx, "nav-TOP");
    assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Topology);
    cx.run_until_parked();
    app.update(cx, |app, _| {
        app.handle_chart_event(
            "topology-history",
            ChartEvent::ZoomIn {
                full: TimeRange::new(base, base + 60_000),
            },
        );
        assert!(app.view.chart_state("topology-history").zoom.is_some());
    });
}

#[gpui::test]
async fn energy_workspace_renders_with_interactive_chart(cx: &mut TestAppContext) {
    use crate::ui::charts::{ChartEvent, TimeRange};
    use hardwarescope::storage::EnergyObservationRow;

    let settings = Settings::default();
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    let row = |id: i64, at_ms: u64, watts: f64| EnergyObservationRow {
        id,
        at_ms,
        domain: "cpu_package".into(),
        kind: "instantaneous_power".into(),
        quality: "directly_observed".into(),
        power_watts: Some(watts),
        energy_joules: None,
        source: "powercap".into(),
        digest: "a".repeat(64),
    };
    app.update(cx, |app, _| {
        app.energy.query.state = super::query::QueryState::Ready;
        app.energy.rows = vec![row(1, 1_000, 10.0), row(2, 2_000, 20.0)];
    });
    click(cx, "nav-PWR");
    assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Power);
    cx.run_until_parked();
    app.update(cx, |app, _| {
        app.handle_chart_event(
            "energy-observations",
            ChartEvent::ZoomIn {
                full: TimeRange::new(1_000, 2_000),
            },
        );
        assert!(app.view.chart_state("energy-observations").zoom.is_some());
    });
}

#[gpui::test]
async fn thermal_intelligence_panel_renders_with_interactive_chart(cx: &mut TestAppContext) {
    use crate::ui::charts::{ChartEvent, TimeRange};

    let settings = Settings::default();
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, _| {
        for index in 0..10u64 {
            app.push_history(
                "cpu.temperature.package",
                index * 1_000,
                Some(50.0 + index as f64),
            );
        }
    });
    click(cx, "nav-PWR");
    assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Power);
    cx.run_until_parked();
    app.update(cx, |app, _| {
        app.handle_chart_event(
            "thermal-intelligence",
            ChartEvent::ZoomIn {
                full: TimeRange::new(0, 10_000),
            },
        );
        assert!(app.view.chart_state("thermal-intelligence").zoom.is_some());
    });
}

#[gpui::test]
async fn power_navigation_starts_energy_and_battery_queries(cx: &mut TestAppContext) {
    let settings = Settings::default();
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "nav-PWR");
    assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Power);
    // Bounded worker queries are started without blocking the UI; no data is
    // fabricated while they are pending or unavailable.
    assert!(app.read_with(cx, |app, _| matches!(
        app.energy.query.state,
        super::query::QueryState::Loading
            | super::query::QueryState::Idle
            | super::query::QueryState::Failed(_)
            | super::query::QueryState::Empty
    )));
    assert!(app.read_with(cx, |app, _| matches!(
        app.battery.query.state,
        super::query::QueryState::Loading
            | super::query::QueryState::Idle
            | super::query::QueryState::Failed(_)
            | super::query::QueryState::Empty
    )));
}

#[gpui::test]
async fn efficiency_comparison_workspace_dispatches_chart_events(cx: &mut TestAppContext) {
    use crate::ui::charts::{ChartEvent, TimeRange};

    let settings = Settings::default();
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "nav-BEN");
    assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Benchmarks);
    cx.run_until_parked();
    app.update(cx, |app, _| {
        app.handle_chart_event(
            "efficiency-comparison",
            ChartEvent::ZoomIn {
                full: TimeRange::new(0, 10_000),
            },
        );
        assert!(app.view.chart_state("efficiency-comparison").zoom.is_some());
    });
}

#[gpui::test]
async fn firmware_navigation_opens_workspace(cx: &mut TestAppContext) {
    let settings = Settings::default();
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "nav-FWM");
    assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Firmware);
    // The database query runs on a worker thread; the page shows an explicit
    // loading/idle/failed state rather than fabricated firmware data.
    assert!(app.read_with(cx, |app, _| matches!(
        app.firmware.query.state,
        super::query::QueryState::Loading
            | super::query::QueryState::Idle
            | super::query::QueryState::Failed(_)
            | super::query::QueryState::Empty
    )));
}

#[gpui::test]
async fn theme_and_language_clicks_update_state(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "chip-DARK");
    click(cx, "chip-DARK");
    assert_eq!(
        app.read_with(cx, |app, _| app.settings.theme),
        ThemePreference::Light
    );
    assert!(!app.read_with(cx, |app, _| app.theme.is_dark()));
    click(cx, "compact-LNG");
    assert_eq!(
        app.read_with(cx, |app, _| app.settings.language),
        Language::Romanian
    );
}

#[gpui::test]
async fn search_input_filters_sensors(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, snapshot_with_sensors(), cx));
    click(cx, "global-search");
    cx.simulate_input("core");
    assert_eq!(
        app.read_with(cx, |app, _| app.view.search.text.clone()),
        "core"
    );
    assert_eq!(
        app.read_with(cx, |app, _| app
            .view
            .visible_sensors(&app.snapshot.sensors)
            .len()),
        1
    );
    cx.simulate_keystrokes("backspace backspace backspace backspace");
    assert_eq!(app.read_with(cx, |app, _| app.view.search.text.clone()), "");
}

#[gpui::test]
async fn favorite_sensor_click_updates_state(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, snapshot_with_sensors(), cx));
    click(cx, "nav-SNS");
    click(cx, "fav-a");
    assert!(app.read_with(cx, |app, _| app.view.favorite_sensors.contains("a")));
    assert!(app.read_with(cx, |app, _| {
        app.settings.favorite_sensors.contains(&"a".to_string())
    }));
    click(cx, "fav-a");
    assert!(!app.read_with(cx, |app, _| app.view.favorite_sensors.contains("a")));
}

#[gpui::test]
async fn benchmark_controls_update_configuration(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "nav-BEN");
    click(cx, "chip-CPU SHA-256 (cryptographic)");
    assert_eq!(
        app.read_with(cx, |app, _| app.benchmark.workload),
        Workload::CpuSha256
    );
    click(cx, "chip-5s");
    assert_eq!(app.read_with(cx, |app, _| app.benchmark.duration_s), 5);
    click(cx, "chip-Storage sequential");
    click(cx, "bench-direct-io");
    assert!(app.read_with(cx, |app, _| app.benchmark.direct_io));
    click(cx, "correlate-telemetry");
    assert!(app.read_with(cx, |app, _| app.benchmark.correlate_telemetry));
    click(cx, "bench-warmup");
    assert!(app.read_with(cx, |app, _| app.benchmark.warm_up));
    click(cx, "bench-repeat");
    assert_eq!(app.read_with(cx, |app, _| app.benchmark.repeats), 3);
}

#[gpui::test]
async fn alert_can_be_added_from_the_interface(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "nav-SET");
    click(cx, "action-Add alert");
    assert_eq!(app.read_with(cx, |app, _| app.settings.alerts.len()), 1);
    assert_eq!(
        app.read_with(cx, |app, _| app.settings.alerts[0].metric),
        AlertMetric::CpuTemperature
    );
}

#[gpui::test]
async fn directory_chooser_sets_benchmark_destination(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "nav-BEN");
    click(cx, "chip-CPU integer");
    click(cx, "chip-Storage sequential");
    let chosen = tempfile::tempdir().unwrap();
    let chosen_path = std::fs::canonicalize(chosen.path()).unwrap();
    click(cx, "action-Choose directory");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| Some(vec![chosen_path.clone()]));
    cx.run_until_parked();
    assert_eq!(
        app.read_with(cx, |app, _| app.settings.benchmark_directory.clone()),
        Some(chosen_path)
    );
    // An invalid selection is rejected and reported.
    click(cx, "action-Choose directory");
    cx.simulate_path_prompt_response(|_| {
        Some(vec![std::path::PathBuf::from("/definitely/missing")])
    });
    cx.run_until_parked();
    assert!(app.read_with(cx, |app, _| {
        app.status_message.contains("not an existing directory")
    }));
}

#[gpui::test]
async fn dashboard_layout_can_be_reordered_pinned_removed_and_restored(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "chip-Edit layout");
    assert!(app.read_with(cx, |app, _| app.view.dashboard_editing));
    let second = app.read_with(cx, |app, _| app.settings.dashboard_cards[1]);
    click(cx, "dash-right-0");
    assert_eq!(
        app.read_with(cx, |app, _| app.settings.dashboard_cards[0]),
        second
    );
    click(cx, "dash-pin-0");
    assert!(app.read_with(cx, |app, _| app.settings.dashboard_pinned.contains(&second)));
    click(cx, "dash-remove-0");
    assert!(!app.read_with(cx, |app, _| app.settings.dashboard_cards.contains(&second)));
    assert!(!app.read_with(cx, |app, _| app.settings.dashboard_pinned.contains(&second)));
    click(cx, "dash-add-cpu_temperature");
    assert!(app.read_with(cx, |app, _| {
        app.settings
            .dashboard_cards
            .contains(&hardwarescope::config::DashboardCard::CpuTemperature)
    }));
    click(cx, "chip-Restore default layout");
    assert_eq!(
        app.read_with(cx, |app, _| app.settings.dashboard_cards.len()),
        hardwarescope::config::DashboardCard::ALL.len()
    );
    click(cx, "chip-60 s");
    assert_eq!(
        app.read_with(cx, |app, _| app.settings.chart_window),
        hardwarescope::config::ChartWindow::M5
    );
}

#[gpui::test]
async fn gpu_selection_prefers_live_adapter_and_remembers_choice(cx: &mut TestAppContext) {
    use hardwarescope::model::snapshot::{GpuInfo, GpuSample, GpuVendor};
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let inventory = Inventory {
        gpus: vec![
            GpuInfo {
                id: "pci:igpu".to_string(),
                name: "Active GPU".to_string(),
                vendor: GpuVendor::Amd,
                ..Default::default()
            },
            GpuInfo {
                id: "pci:dgpu".to_string(),
                name: "Suspended GPU".to_string(),
                vendor: GpuVendor::Nvidia,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let snapshot = Snapshot {
        gpus: vec![
            GpuSample {
                id: "pci:igpu".to_string(),
                utilization_percent: Some(0.0),
                ..Default::default()
            },
            GpuSample {
                id: "pci:dgpu".to_string(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let (app, cx) =
        cx.add_window_view(|_, cx| test_app_with_inventory(settings, inventory, snapshot, cx));
    // The remembered GPU takes precedence after an explicit choice.
    click(cx, "chip-Suspended GPU");
    assert_eq!(
        app.read_with(cx, |app, _| app.settings.selected_gpu_id.clone()),
        Some("pci:dgpu".to_string())
    );
    click(cx, "chip-Active GPU");
    assert_eq!(
        app.read_with(cx, |app, _| app.settings.selected_gpu_id.clone()),
        Some("pci:igpu".to_string())
    );
}

#[gpui::test]
async fn sensor_groups_collapse_and_expand(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, snapshot_with_sensors(), cx));
    click(cx, "nav-SNS");
    click(cx, "group-coretemp");
    assert!(app.read_with(cx, |app, _| {
        app.settings
            .collapsed_sensor_groups
            .contains(&"coretemp".to_string())
    }));
    click(cx, "sensors-expand-all");
    assert!(app.read_with(cx, |app, _| app.settings.collapsed_sensor_groups.is_empty()));
    click(cx, "sensors-collapse-all");
    assert!(app.read_with(cx, |app, _| {
        app.settings
            .collapsed_sensor_groups
            .contains(&"nvme".to_string())
    }));
}

#[gpui::test]
async fn cpu_topology_selection_updates_inspector(cx: &mut TestAppContext) {
    use hardwarescope::model::snapshot::{CpuCoreTopology, CpuInfo, CpuPackageTopology};
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let mut cpu = CpuInfo::default();
    cpu.topology.packages.push(CpuPackageTopology {
        id: 0,
        cores: vec![CpuCoreTopology {
            id: 0,
            siblings: vec![0, 1],
            numa_node: Some(0),
            core_class: None,
        }],
    });
    let inventory = Inventory {
        cpu,
        ..Default::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| {
        test_app_with_inventory(settings, inventory, Snapshot::default(), cx)
    });
    click(cx, "nav-CPU");
    click(cx, "cpu-1");
    assert_eq!(app.read_with(cx, |app, _| app.view.selected_cpu), Some(1));
}

#[gpui::test]
async fn metric_inspector_actions_update_state_and_clipboard(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, snapshot_with_sensors(), cx));
    click(cx, "nav-SNS");
    click(cx, "inspect-a");
    assert_eq!(
        app.read_with(cx, |app, _| app.view.selected_sensor.clone()),
        Some("a".to_string())
    );
    click(cx, "inspect-fav");
    assert!(app.read_with(cx, |app, _| app.view.favorite_sensors.contains("a")));
    click(cx, "inspect-alert");
    assert_eq!(app.read_with(cx, |app, _| app.settings.alerts.len()), 1);
    click(cx, "inspect-copy");
    let clipboard = cx.read_from_clipboard().expect("clipboard content");
    let text = clipboard.text().unwrap_or_default();
    assert!(text.contains("coretemp"), "clipboard: {text}");
    click(cx, "inspect-close");
    assert_eq!(
        app.read_with(cx, |app, _| app.view.selected_sensor.clone()),
        None
    );
}

#[gpui::test]
async fn alert_notification_is_delivered_only_when_enabled(cx: &mut TestAppContext) {
    use hardwarescope::alerts::{AlertMetric, AlertRule};
    let mut settings = Settings {
        language: Language::English,
        notifications_enabled: true,
        ..Settings::default()
    };
    settings.alerts.push(AlertRule {
        min_duration_s: 0,
        cooldown_s: 0,
        hysteresis: 0.0,
        ..AlertRule::new("cpu-hot", AlertMetric::CpuTemperature, 90.0)
    });
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, cx| {
        let snapshot = Snapshot {
            sensors: vec![sensor("t", "k10temp", "Tctl", Some(95.0))],
            ..Snapshot::default()
        };
        let events = app.ingest(snapshot);
        assert_eq!(events.len(), 1);
        app.notify_alerts(&events, cx);
    });
    let notifications = cx.shown_system_notifications();
    assert_eq!(notifications.len(), 1);
    assert!(notifications[0].body.contains("CPU"));
}

#[gpui::test]
async fn chart_pointer_inspection_and_zoom_change_state(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    let base = hardwarescope::model::unix_millis();
    app.update(cx, |app, cx| {
        for index in 0..10u64 {
            app.push_history("cpu.usage.total", base + index * 1000, Some(index as f64));
        }
        cx.notify();
    });
    cx.run_until_parked();
    let bounds = cx.debug_bounds("overview-cpu").expect("CPU chart");
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::default());
    cx.run_until_parked();
    let key = format!(
        "overview-cpu:{}",
        hardwarescope::i18n::t(Language::English, "overview.chart_cpu")
    );
    let hover = app
        .read_with(cx, |app, _| app.view.chart_state(&key).hover)
        .expect("pointer inspection");
    assert!(
        hover.timestamp_ms.abs_diff(base + 4500) <= 50,
        "expected the middle sample at {}, got {}",
        base + 4500,
        hover.timestamp_ms
    );
    assert!((hover.fraction - 0.5).abs() < 0.02);

    click(cx, "chart-overview-cpu-zoom-in");
    let state = app.read_with(cx, |app, _| app.view.chart_state(&key));
    let zoom = state.zoom.expect("zoom range");
    assert!(zoom.1 - zoom.0 < 9_000, "zoom must reduce the visible span");
    assert!(state.frozen);
    click(cx, "chart-overview-cpu-freeze");
    assert!(!app.read_with(cx, |app, _| app.view.chart_state(&key).frozen));
    assert_eq!(
        app.read_with(cx, |app, _| app.view.chart_state(&key).zoom),
        None
    );
}

#[gpui::test]
async fn recording_metric_selection_updates_settings(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "nav-HIS");
    click(cx, "cat-cpu");
    assert!(!app.read_with(cx, |app, _| app.settings.recording_record_all));
    assert!(app.read_with(cx, |app, _| {
        app.settings
            .recording_metrics
            .contains(&"cpu.usage.total".to_string())
    }));
    click(cx, "metric-cpu.usage.total");
    assert!(!app.read_with(cx, |app, _| {
        app.settings
            .recording_metrics
            .contains(&"cpu.usage.total".to_string())
    }));
    click(cx, "rec-all");
    assert!(app.read_with(cx, |app, _| app.settings.recording_record_all));
    assert!(app.read_with(cx, |app, _| app.settings.recording_metrics.is_empty()));
}

#[gpui::test]
async fn workspace_profiles_create_select_rename_and_delete(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    let initial = app.read_with(cx, |app, _| app.settings.workspaces.len());
    assert!(initial >= 6);

    click(cx, "ws-new");
    assert_eq!(
        app.read_with(cx, |app, _| app.settings.workspaces.len()),
        initial + 1
    );
    assert_eq!(
        app.read_with(cx, |app, _| app.settings.active_workspace),
        initial
    );

    click(cx, "ws-dup");
    assert_eq!(
        app.read_with(cx, |app, _| app.settings.workspaces.len()),
        initial + 2
    );

    click(cx, "ws-0");
    assert_eq!(app.read_with(cx, |app, _| app.settings.active_workspace), 0);
    assert_eq!(
        app.read_with(cx, |app, _| app.settings.dashboard_cards.clone()),
        app.read_with(cx, |app, _| app.settings.workspaces[0].cards.clone())
    );

    let old_name = app.read_with(cx, |app, _| app.settings.workspaces[0].name.clone());
    click(cx, "ws-ren");
    for _ in 0..old_name.chars().count() {
        cx.simulate_keystrokes("backspace");
    }
    cx.simulate_input("Renamed");
    cx.simulate_keystrokes("enter");
    assert_eq!(
        app.read_with(cx, |app, _| app.settings.workspaces[0].name.clone()),
        "Renamed"
    );

    click(cx, "ws-del");
    assert_eq!(
        app.read_with(cx, |app, _| app.settings.workspaces.len()),
        initial + 1
    );
    assert!(!app.read_with(cx, |app, _| {
        app.settings.workspaces.iter().any(|w| w.name == "Renamed")
    }));
}

#[gpui::test]
async fn command_palette_executes_real_actions(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "global-search");
    cx.simulate_keystrokes("ctrl-k");
    assert!(app.read_with(cx, |app, _| app.view.command_palette_open));
    cx.simulate_input("sensors");
    let first = app.read_with(cx, |app, _| {
        app.filtered_commands()
            .first()
            .map(|command| command.label.clone())
    });
    assert!(first.unwrap_or_default().contains("Sensors"));
    cx.simulate_keystrokes("enter");
    assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Sensors);
    assert!(!app.read_with(cx, |app, _| app.view.command_palette_open));
    cx.simulate_keystrokes("ctrl-k");
    assert!(app.read_with(cx, |app, _| app.view.command_palette_open));
    cx.simulate_keystrokes("escape");
    assert!(!app.read_with(cx, |app, _| app.view.command_palette_open));

    // A configuration command navigates to the real workspace.
    cx.simulate_keystrokes("ctrl-k");
    cx.simulate_input("benchmark configuration");
    cx.simulate_keystrokes("enter");
    assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Benchmarks);
}

#[gpui::test]
async fn hardware_snapshots_can_be_saved_compared_exported_and_deleted(cx: &mut TestAppContext) {
    let export_dir = tempfile::tempdir().unwrap();
    let settings = Settings {
        language: Language::English,
        export_directory: Some(export_dir.path().to_path_buf()),
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, _| {
        app.storage = Some(Storage::in_memory().unwrap());
        // Isolated in-memory owner; no real profile is touched.
        app.profile_owned = true;
    });
    click(cx, "nav-OS");
    click(cx, "action-Save snapshot");
    click(cx, "action-Save snapshot");
    assert_eq!(app.read_with(cx, |app, _| app.saved_snapshots.len()), 2);
    click(cx, "snap-select-0");
    assert_eq!(app.read_with(cx, |app, _| app.snapshot_selection.len()), 1);
    // Select the remaining snapshot through the same state transition;
    // hit-testing a second row is covered by the other GPUI tests.
    let second = app.read_with(cx, |app, _| {
        app.saved_snapshots
            .iter()
            .find(|saved| !app.snapshot_selection.contains(&saved.id))
            .map(|saved| saved.id)
            .unwrap()
    });
    app.update(cx, |app, _| app.toggle_snapshot_selection(second));
    assert!(
        app.read_with(cx, |app, _| app.snapshot_comparison.is_some()),
        "selection: {:?}",
        app.read_with(cx, |app, _| app.snapshot_selection.clone())
    );
    click(cx, "snap-export-json");
    let exported = std::fs::read_dir(export_dir.path()).unwrap().count();
    assert!(exported >= 1, "comparison export must be published");
    click(cx, "snap-delete-0");
    click(cx, "snap-delete-0");
    assert_eq!(app.read_with(cx, |app, _| app.saved_snapshots.len()), 1);
}

#[gpui::test]
async fn diagnostics_workspace_filters_and_acknowledges(cx: &mut TestAppContext) {
    use hardwarescope::diagnostics::{
        DiagnosticAvailability, DiagnosticCategory, DiagnosticObservation, DiagnosticSeverity,
        EvidenceKind, ObservationState,
    };
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, _| {
        app.diagnostics.history.push(DiagnosticObservation {
            rule_id: "test.rule".to_string(),
            category: DiagnosticCategory::Storage,
            severity: DiagnosticSeverity::Warning,
            title_key: "diagnostics.rule.smart_health_failed",
            device: None,
            source: "fixture".to_string(),
            evidence: Some("synthetic".to_string()),
            explanation_key: "diagnostics.explain.generic",
            limitations_key: "diagnostics.limit.read_only",
            recommendation_key: "recommendation.generic",
            evidence_kind: EvidenceKind::Informational,
            availability: DiagnosticAvailability::Available,
            timestamp_ms: 1,
            state: ObservationState::Active,
        });
    });
    click(cx, "nav-DIA");
    click(cx, "diag-filter-storage");
    assert_eq!(
        app.read_with(cx, |app, _| app.view.diagnostic_filter),
        Some(DiagnosticCategory::Storage)
    );
    click(cx, "diag-ack-test.rule");
    assert_eq!(
        app.read_with(cx, |app, _| app.diagnostics.history[0].state),
        ObservationState::Acknowledged
    );
}

#[gpui::test]
async fn benchmark_suites_can_be_saved_duplicated_selected_and_deleted(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "nav-BEN");
    let initial = app.read_with(cx, |app, _| app.settings.benchmark_suites.len());
    assert!(initial >= 3);
    click(cx, "action-Save suite");
    assert_eq!(
        app.read_with(cx, |app, _| app.settings.benchmark_suites.len()),
        initial + 1
    );
    click(cx, "suite-dup");
    assert_eq!(
        app.read_with(cx, |app, _| app.settings.benchmark_suites.len()),
        initial + 2
    );
    click(cx, "suite-del");
    assert_eq!(
        app.read_with(cx, |app, _| app.settings.benchmark_suites.len()),
        initial + 1
    );
    click(cx, "suite-0");
    assert_eq!(app.read_with(cx, |app, _| app.settings.selected_suite), 0);
    click(cx, "suite-scaling");
    let threads: Vec<usize> = app.read_with(cx, |app, _| {
        app.settings.benchmark_suites[app.settings.selected_suite]
            .steps
            .iter()
            .map(|step| step.threads)
            .collect()
    });
    assert_eq!(threads, vec![1, 2, 4], "conservative scaling thread counts");
}

#[gpui::test]
async fn compact_window_opens_and_shares_the_application_entity(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    let before = cx.update(|_, cx| cx.windows().len());
    click(cx, "compact-open");
    cx.run_until_parked();
    let after = cx.update(|_, cx| cx.windows().len());
    assert_eq!(after, before + 1, "compact window must open");
    // The compact view holds the same entity; the app must still be readable.
    assert!(app.read_with(cx, |app, _| app.settings.language == Language::English));
}

#[gpui::test]
async fn process_pinning_shows_bounded_history(cx: &mut TestAppContext) {
    use hardwarescope::model::snapshot::ProcessSample;
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let snapshot = Snapshot {
        processes: vec![ProcessSample {
            pid: 100,
            name: "worker".to_string(),
            start_time_s: Some(5.0),
            cpu_percent: Some(10.0),
            ..ProcessSample::default()
        }],
        process_fresh: true,
        ..Snapshot::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, snapshot, cx));
    click(cx, "nav-PS");
    click(cx, "process-tree");
    assert!(app.read_with(cx, |app, _| app.view.process_tree));
    click(cx, "process-tree");
    assert!(!app.read_with(cx, |app, _| app.view.process_tree));
    click(cx, "pin-0");
    assert_eq!(app.read_with(cx, |app, _| app.process_history.len()), 1);
    click(cx, "pin-0");
    assert_eq!(app.read_with(cx, |app, _| app.process_history.len()), 0);
}

#[gpui::test]
async fn inventory_is_rediscovered_automatically_without_overlap(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, _| {
        app.last_inventory_refresh =
            std::time::Instant::now() - INVENTORY_REFRESH_INTERVAL - Duration::from_secs(1);
    });
    app.update(cx, |app, cx| {
        app.poll(cx);
    });
    assert!(app.read_with(cx, |app, _| app.inventory_pending.is_some()));
    // A second poll must not start a second refresh.
    app.update(cx, |app, cx| {
        app.poll(cx);
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        app.update(cx, |app, cx| {
            app.poll(cx);
        });
        if app.read_with(cx, |app, _| app.inventory_pending.is_none()) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "inventory refresh did not finish"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[gpui::test]
async fn tray_actions_pause_and_resume_monitoring(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    let sender = app.update(cx, |app, _| app.create_tray_channel());
    sender.send(TrayAction::Pause).unwrap();
    app.update(cx, |app, cx| {
        app.poll(cx);
    });
    assert!(app.read_with(cx, |app, _| app.view.paused));
    sender.send(TrayAction::Resume).unwrap();
    app.update(cx, |app, cx| {
        app.poll(cx);
    });
    assert!(!app.read_with(cx, |app, _| app.view.paused));
    sender.send(TrayAction::Open).unwrap();
    app.update(cx, |app, cx| {
        app.poll(cx);
    });
}

#[gpui::test]
async fn history_comparison_export_is_validated_end_to_end(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("history.sqlite3");
    let exports = dir.path().join("exports");
    let (a, b) = {
        let mut storage = Storage::open(&database).unwrap();
        let a = storage.start_session("A", 1_000, 1000).unwrap();
        let b = storage.start_session("B", 2_000, 2000).unwrap();
        storage
            .insert_samples(
                a,
                &[
                    hardwarescope::storage::SampleRow {
                        metric_id: "cpu".to_string(),
                        timestamp_ms: 1_500,
                        value: Some(1.5),
                    },
                    hardwarescope::storage::SampleRow {
                        metric_id: "other".to_string(),
                        timestamp_ms: 1_600,
                        value: Some(9.0),
                    },
                ],
            )
            .unwrap();
        storage
            .insert_samples(
                b,
                &[hardwarescope::storage::SampleRow {
                    metric_id: "cpu".to_string(),
                    timestamp_ms: 2_100,
                    value: Some(2.5),
                }],
            )
            .unwrap();
        storage
            .finish_session(a, hardwarescope::storage::SessionStatus::Completed, 3_000)
            .unwrap();
        storage
            .finish_session(b, hardwarescope::storage::SessionStatus::Completed, 3_000)
            .unwrap();
        (a, b)
    };
    let settings = Settings {
        language: Language::English,
        export_directory: Some(exports.clone()),
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, _| {
        app.database_path = database;
        app.analysis.session_id = Some(a);
        app.analysis.compare_session_id = Some(b);
        app.analysis.selected_metric = Some("cpu".to_string());
    });
    click(cx, "nav-HIS");
    click(cx, "history-export-csv");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while app.read_with(cx, |app, _| app.pending_job.is_some()) {
        app.update(cx, |app, cx| {
            app.poll(cx);
        });
        assert!(
            std::time::Instant::now() < deadline,
            "export did not finish"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let files: Vec<_> = std::fs::read_dir(&exports).unwrap().flatten().collect();
    assert_eq!(files.len(), 1, "one published export");
    let mut reader = csv::Reader::from_path(files[0].path()).unwrap();
    let rows: Vec<csv::StringRecord> = reader.records().map(|row| row.unwrap()).collect();
    assert_eq!(rows.len(), 2, "only the selected metric, both sessions");
    assert!(rows.iter().any(|row| row.get(0) == Some("A")
        && row.get(3) == Some("1500")
        && row.get(4) == Some("500")
        && row.get(5) == Some("1.5")));
    assert!(
        rows.iter()
            .any(|row| row.get(0) == Some("B") && row.get(5) == Some("2.5"))
    );
    assert!(!rows.iter().any(|row| row.get(2) == Some("other")));
}

#[gpui::test]
async fn tab_traversal_activates_navigation(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "global-search");
    cx.simulate_keystrokes("tab tab enter");
    assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Processor);
}

#[gpui::test]
async fn ime_text_replacement_uses_utf16_offsets(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler as _;
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "global-search");
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.view.search.set_text("abc");
            // Replace the first two characters with a multi-byte one.
            app.replace_text_in_range(Some(0..2), "ș", window, cx);
            assert_eq!(app.view.search.text, "șc");
            assert_eq!(app.text_length_utf16(window, cx), Some(2));
            app.set_selected_text_range(0..1, window, cx);
            let selection = app.selected_text_range(false, window, cx).unwrap();
            assert_eq!(selection.range, 0..1);
            assert!(!selection.reversed);
            // Range text is returned in UTF-16 units.
            let mut adjusted = None;
            assert_eq!(
                app.text_for_range(1..2, &mut adjusted, window, cx)
                    .as_deref(),
                Some("c")
            );
            assert_eq!(adjusted, Some(1..2));
        });
    });
    cx.update(|_, cx| {
        app.update(cx, |_, cx| cx.notify());
    });
    cx.run_until_parked();
    let field = cx
        .debug_bounds("global-search")
        .expect("search field bounds");
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            let bounds = app
                .bounds_for_range(0..1, field, window, cx)
                .expect("real text bounds after layout");
            assert!(bounds.size.width > px(0.0));
            assert!(bounds.left() >= field.left());
            let index = app.character_index_for_point(
                gpui::point(field.left() + px(1.0), field.top() + px(4.0)),
                window,
                cx,
            );
            assert_eq!(index, Some(0));
        });
    });
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.replace_and_mark_text_in_range(None, "ă", Some(1..1), window, cx);
            assert_eq!(app.marked_text_range(window, cx), Some(0..1));
            app.unmark_text(window, cx);
            assert_eq!(app.marked_text_range(window, cx), None);
            app.replace_and_mark_text_in_range(None, "â", None, window, cx);
            assert!(app.marked_text_range(window, cx).is_some());
            app.replace_text_in_range(None, "î", window, cx);
            assert_eq!(
                app.marked_text_range(window, cx),
                None,
                "commit clears composition"
            );
        });
    });
}

#[gpui::test]
async fn recording_metadata_can_be_renamed_from_history(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, _| {
        app.storage = Some(Storage::in_memory().unwrap());
    });
    app.update(cx, |app, _| {
        let id = app
            .storage
            .as_mut()
            .unwrap()
            .start_session("Original", 1, 1000)
            .unwrap();
        assert_eq!(id, 1);
        app.sessions = app.storage.as_ref().unwrap().sessions().unwrap();
    });
    click(cx, "nav-HIS");
    click(cx, "name-1");
    for _ in 0.."Original".len() {
        cx.simulate_keystrokes("backspace");
    }
    cx.simulate_input("Renamed");
    cx.simulate_keystrokes("enter");
    assert_eq!(
        app.read_with(cx, |app, _| app.sessions[0].label.clone()),
        "Renamed"
    );
    assert_eq!(
        app.read_with(cx, |app, _| {
            app.storage.as_ref().unwrap().sessions().unwrap()[0]
                .label
                .clone()
        }),
        "Renamed"
    );
}

#[gpui::test]
async fn a_lost_export_cancels_the_pending_delete(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("history.sqlite3");
    let mut storage = Storage::open(&path).unwrap();
    let id = storage.start_session("Not exported", 1, 1000).unwrap();
    storage
        .finish_session(id, hardwarescope::storage::SessionStatus::Completed, 2)
        .unwrap();
    let (app, cx) =
        cx.add_window_view(|_, cx| test_app(Settings::default(), Snapshot::default(), cx));
    app.update(cx, |app, cx| {
        app.storage = Some(storage);
        app.profile_owned = true;
        // The export worker dies without an answer.
        let (sender, receiver) = channel();
        app.pending_job = Some(receiver);
        app.delete_after_export = Some(id);
        drop(sender);
        app.poll(cx);
        assert_eq!(app.delete_after_export, None);
        // A later export of something else succeeds.
        let (sender, receiver) = channel();
        app.pending_job = Some(receiver);
        sender
            .send(JobOutcome::Exported("Exported".into()))
            .unwrap();
        app.poll(cx);
        assert_eq!(app.storage.as_ref().unwrap().sessions().unwrap().len(), 1);
    });
}

#[gpui::test]
async fn a_running_export_never_deletes_another_recording(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("history.sqlite3");
    let mut storage = Storage::open(&path).unwrap();
    let id = storage.start_session("Not exported", 1, 1000).unwrap();
    storage
        .finish_session(id, hardwarescope::storage::SessionStatus::Completed, 2)
        .unwrap();
    let settings = Settings {
        export_directory: Some(directory.path().join("exports")),
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, cx| {
        app.storage = Some(storage);
        app.profile_owned = true;
        app.database_path = path;
        // Another recording is being exported.
        let (sender, receiver) = channel();
        app.pending_job = Some(receiver);
        app.export_handle = Some(std::thread::spawn(|| ()));
        app.request_delete_session(id);
        app.request_delete_session(id);
        sender
            .send(JobOutcome::Exported("Exported 1 samples to a.csv".into()))
            .unwrap();
        app.poll(cx);
        let sessions = app.storage.as_ref().unwrap().sessions().unwrap();
        assert_eq!(sessions.len(), 1, "{}", app.status_message);
    });
}

#[gpui::test]
async fn deleting_a_recording_exports_first_when_a_destination_is_set(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("db.sqlite3");
    let exports = dir.path().join("exports");
    let mut storage = Storage::open(&database).unwrap();
    let id = storage.start_session("To delete", 1, 1000).unwrap();
    storage
        .insert_samples(
            id,
            &[hardwarescope::storage::SampleRow {
                metric_id: "cpu".to_string(),
                timestamp_ms: 1,
                value: Some(1.0),
            }],
        )
        .unwrap();
    storage
        .finish_session(id, hardwarescope::storage::SessionStatus::Completed, 2)
        .unwrap();
    let sessions = storage.sessions().unwrap();
    let settings = Settings {
        language: Language::English,
        export_directory: Some(exports.clone()),
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, _| {
        app.database_path = database;
        app.storage = Some(storage);
        app.sessions = sessions;
        app.profile_owned = true;
    });
    click(cx, "nav-HIS");
    click(cx, "del-1");
    click(cx, "del-1");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while app.read_with(cx, |app, _| app.pending_job.is_some()) {
        app.update(cx, |app, cx| {
            app.poll(cx);
        });
        assert!(
            std::time::Instant::now() < deadline,
            "export-before-delete did not finish"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        app.read_with(cx, |app, _| app.sessions.is_empty()),
        "recording must be deleted after a successful export: {}",
        app.read_with(cx, |app, _| app.status_message.clone())
    );
    assert_eq!(std::fs::read_dir(&exports).unwrap().count(), 1);
}

fn wait_for_background(app: &gpui::Entity<HardwareScopeApp>, cx: &mut gpui::VisualTestContext) {
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while app.read_with(cx, |app, _| app.pending_job.is_some()) {
        app.update(cx, |app, cx| {
            app.poll(cx);
        });
        assert!(
            std::time::Instant::now() < deadline,
            "background work did not finish"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[gpui::test]
async fn profile_backup_and_restore_run_from_the_settings_ui(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    std::fs::create_dir_all(&profile).unwrap();
    Settings::default()
        .save_to(&profile.join("settings.json"))
        .unwrap();
    let destination = tempfile::tempdir().unwrap();
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, _| {
        app.profile_path = profile;
    });
    click(cx, "nav-SET");

    click(cx, "action-Create backup");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| Some(vec![destination.path().to_path_buf()]));
    cx.run_until_parked();
    wait_for_background(&app, cx);
    let backup = std::fs::read_dir(destination.path())
        .unwrap()
        .flatten()
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("hardwarescope-backup-")
        })
        .expect("backup directory")
        .path();
    assert!(backup.join("manifest.json").is_file());
    assert!(backup.join("settings.json").is_file());

    click(cx, "action-Restore backup");
    cx.simulate_path_prompt_response(|_| Some(vec![backup]));
    cx.run_until_parked();
    wait_for_background(&app, cx);
    let restored = std::fs::read_dir(destination.path())
        .unwrap()
        .flatten()
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("hardwarescope-restored-")
        })
        .expect("restored directory")
        .path();
    assert!(restored.join("settings.json").is_file());
}

#[gpui::test]
async fn graphical_restart_restores_persisted_state(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    std::fs::create_dir_all(&profile).unwrap();
    let settings_path = profile.join("settings.json");
    let database = profile.join("hardwarescope.sqlite3");

    {
        let settings = Settings {
            language: Language::English,
            ..Settings::default()
        };
        let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
        app.update(cx, |app, _| {
            app.profile_owned = true;
            app.settings_path = settings_path.clone();
            app.database_path = database.clone();
            app.profile_path = profile.clone();
            app.storage = Some(Storage::open(&database).unwrap());
        });

        // Preferences and a workspace.
        click(cx, "chip-DARK");
        click(cx, "chip-DARK");
        click(cx, "ws-new");
        // User-defined alert.
        click(cx, "nav-SET");
        click(cx, "action-Add alert");
        // Benchmark suite.
        click(cx, "nav-BEN");
        click(cx, "action-Save suite");
        // Hardware snapshot.
        click(cx, "nav-OS");
        click(cx, "action-Save snapshot");
        // A real persisted recording session (written through the same
        // storage layer the recording engine uses).
        app.update(cx, |app, _| {
            let storage = app.storage.as_mut().unwrap();
            let id = storage
                .start_session_with_metadata("Restart recording", "description", 1_000, 1_000)
                .unwrap();
            storage
                .insert_samples(
                    id,
                    &[hardwarescope::storage::SampleRow {
                        metric_id: "cpu.usage".to_string(),
                        timestamp_ms: 1_000,
                        value: Some(1.0),
                    }],
                )
                .unwrap();
            storage
                .finish_session(id, hardwarescope::storage::SessionStatus::Completed, 2_000)
                .unwrap();
        });
        // Language last so earlier selectors stay English.
        click(cx, "compact-LNG");
    }

    // Independent reopen from the persisted profile.
    let restored = Settings::load_from(&settings_path);
    assert_eq!(restored.theme, ThemePreference::Light);
    assert_eq!(restored.language, Language::Romanian);
    assert!(
        restored.workspaces.len() >= 7,
        "created workspace persisted"
    );
    assert_eq!(restored.alerts.len(), 1);
    assert!(
        restored.benchmark_suites.len() >= 4,
        "saved suite persisted"
    );

    let storage = Storage::open_read_only(&database).unwrap();
    assert!(
        !storage.sessions().unwrap().is_empty(),
        "recording persisted"
    );
    assert!(
        !storage.snapshots().unwrap().is_empty(),
        "snapshot persisted"
    );

    let (app2, _cx2) = cx.add_window_view(|_, cx| {
        let mut app = test_app(restored.clone(), Snapshot::default(), cx);
        app.storage = Some(Storage::open_read_only(&database).unwrap());
        app.sessions = app.storage.as_ref().unwrap().sessions().unwrap();
        app.saved_snapshots = app.storage.as_ref().unwrap().snapshots().unwrap();
        app
    });
    assert!(app2.read_with(_cx2, |app, _| app.settings.theme == ThemePreference::Light));
    assert!(app2.read_with(_cx2, |app, _| app.settings.language == Language::Romanian));
    assert!(app2.read_with(_cx2, |app, _| !app.sessions.is_empty()));
    assert!(app2.read_with(_cx2, |app, _| !app.saved_snapshots.is_empty()));
}

#[gpui::test]
async fn component_text_follows_the_selected_language(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, _| {
        assert_eq!(app.theme.tr("value.unavailable"), "unavailable");
        app.cycle_language();
        assert_eq!(app.theme.tr("value.unavailable"), "indisponibil");
    });
}

#[gpui::test]
async fn secondary_instance_does_not_persist_settings(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    let path = app.read_with(cx, |app, _| app.settings_path.clone());
    let _ = std::fs::remove_file(&path);
    click(cx, "chip-DARK");
    assert!(!path.exists(), "secondary instance must not write settings");
    assert!(
        app.read_with(cx, |app, _| !app.status_message.is_empty()),
        "the refused write must be reported"
    );
}

#[gpui::test]
async fn benchmark_results_can_be_selected_for_comparison(cx: &mut TestAppContext) {
    use hardwarescope::benchmark::{BenchmarkConfig, BenchmarkLimits, Workload, run_benchmark};
    let export_dir = tempfile::tempdir().unwrap();
    let settings = Settings {
        language: Language::English,
        export_directory: Some(export_dir.path().to_path_buf()),
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    let result = run_benchmark(
        &BenchmarkConfig {
            workload: Workload::CpuInteger,
            duration: Duration::from_millis(10),
            ..Default::default()
        },
        &BenchmarkLimits::default(),
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicU8::new(0)),
    );
    app.update(cx, |app, _| {
        app.benchmark.results = vec![result.clone(), result];
    });
    click(cx, "nav-BEN");
    click(cx, "cmp-0");
    click(cx, "cmp-1");
    assert_eq!(
        app.read_with(cx, |app, _| app.view.benchmark_compare.clone()),
        vec![0, 1]
    );
    click(cx, "cmp-export-json");
    let export = std::fs::read_dir(export_dir.path())
        .unwrap()
        .flatten()
        .next()
        .expect("comparison export")
        .path();
    let parsed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(export).unwrap()).unwrap();
    assert_eq!(parsed["format"], "hardwarescope.benchmark-comparison");
    assert_eq!(parsed["comparison"]["relative"], 1.0);
    click(cx, "cmp-0");
    assert_eq!(
        app.read_with(cx, |app, _| app.view.benchmark_compare.clone()),
        vec![1]
    );
}

#[gpui::test]
async fn import_snapshot_and_compare_works(cx: &mut TestAppContext) {
    use hardwarescope::snapshot::HardwareSnapshot;
    let dir = tempfile::tempdir().unwrap();
    let valid = dir.path().join("snapshot.json");
    let snapshot = HardwareSnapshot {
        name: "Imported".to_string(),
        created_at_ms: 500,
        ..HardwareSnapshot::default()
    };
    std::fs::write(&valid, snapshot.to_json().unwrap()).unwrap();
    let invalid = dir.path().join("invalid.json");
    std::fs::write(&invalid, b"{\"version\": 99}").unwrap();

    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, _| {
        app.storage = Some(Storage::in_memory().unwrap());
        app.profile_owned = true;
    });
    click(cx, "nav-OS");
    click(cx, "action-Save snapshot");
    click(cx, "action-Import");
    cx.simulate_path_prompt_response(|_| Some(vec![valid]));
    cx.run_until_parked();
    assert_eq!(app.read_with(cx, |app, _| app.saved_snapshots.len()), 2);
    assert!(app.read_with(cx, |app, _| {
        app.saved_snapshots
            .iter()
            .any(|saved| saved.name == "Imported")
    }));

    click(cx, "snap-select-0");
    // The second row is outside the harness hit-test area; drive the same
    // state transition directly while the first click above proves the chip.
    let second = app.read_with(cx, |app, _| {
        app.saved_snapshots
            .iter()
            .find(|saved| !app.snapshot_selection.contains(&saved.id))
            .map(|saved| saved.id)
            .unwrap()
    });
    app.update(cx, |app, _| app.toggle_snapshot_selection(second));
    assert!(app.read_with(cx, |app, _| app.snapshot_comparison.is_some()));

    let before = app.read_with(cx, |app, _| app.saved_snapshots.len());
    click(cx, "action-Import");
    cx.simulate_path_prompt_response(|_| Some(vec![invalid]));
    cx.run_until_parked();
    assert_eq!(
        app.read_with(cx, |app, _| app.saved_snapshots.len()),
        before
    );
    assert!(app.read_with(cx, |app, _| app.status_message.contains("Import failed")));
}

#[gpui::test]
async fn closing_the_compact_window_keeps_the_application_alive(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "compact-open");
    cx.run_until_parked();
    assert_eq!(cx.update(|_, cx| cx.windows().len()), 2);

    cx.update(|_, cx| {
        let windows = cx.windows();
        windows[1]
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
    });
    cx.run_until_parked();
    assert_eq!(cx.update(|_, cx| cx.windows().len()), 1);

    // The main window and its shared state remain usable.
    click(cx, "nav-SNS");
    assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Sensors);
}

#[gpui::test]
async fn recorded_sessions_can_be_compared_from_history(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("compare.sqlite3");
    let (a, b) = {
        let mut storage = Storage::open(&database).unwrap();
        let a = storage.start_session("A", 1_000, 1000).unwrap();
        let b = storage.start_session("B", 2_000, 2000).unwrap();
        for (session, timestamp) in [(a, 1_500u64), (b, 2_100u64)] {
            storage
                .insert_samples(
                    session,
                    &[hardwarescope::storage::SampleRow {
                        metric_id: "cpu".to_string(),
                        timestamp_ms: timestamp,
                        value: Some(1.0),
                    }],
                )
                .unwrap();
        }
        storage
            .finish_session(a, hardwarescope::storage::SessionStatus::Completed, 3_000)
            .unwrap();
        storage
            .finish_session(b, hardwarescope::storage::SessionStatus::Completed, 3_000)
            .unwrap();
        (a, b)
    };
    assert_eq!((a, b), (1, 2));

    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, _| {
        app.database_path = database;
        app.storage = Some(Storage::open_read_only(&app.database_path).unwrap());
        app.sessions = app.storage.as_ref().unwrap().sessions().unwrap();
        app.analysis.session_id = Some(a);
        app.analysis.selected_metric = Some("cpu".to_string());
        app.analysis.metrics = vec!["cpu".to_string()];
    });
    click(cx, "nav-HIS");
    click(cx, "cmp-2");
    assert_eq!(
        app.read_with(cx, |app, _| app.analysis.compare_session_id),
        Some(b)
    );
}

#[gpui::test]
async fn snapshot_metadata_can_be_renamed(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, _| {
        app.storage = Some(Storage::in_memory().unwrap());
        app.profile_owned = true;
    });
    click(cx, "nav-OS");
    click(cx, "action-Save snapshot");
    let original = app.read_with(cx, |app, _| app.saved_snapshots[0].name.clone());
    click(cx, "snap-name-0");
    for _ in 0..original.chars().count() {
        cx.simulate_keystrokes("backspace");
    }
    cx.simulate_input("Renamed snapshot");
    cx.simulate_keystrokes("enter");
    assert_eq!(
        app.read_with(cx, |app, _| app.saved_snapshots[0].name.clone()),
        "Renamed snapshot"
    );
    assert_eq!(
        app.read_with(cx, |app, _| {
            app.storage.as_ref().unwrap().snapshots().unwrap()[0]
                .name
                .clone()
        }),
        "Renamed snapshot"
    );
}

#[gpui::test]
async fn minimize_to_tray_effect_is_dispatchable_without_a_window(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let entity = cx.update(|cx| cx.new(|cx| test_app(settings, Snapshot::default(), cx)));
    assert_eq!(cx.update(|cx| cx.windows().len()), 0);
    // The real handler runs the effect; with no windows there is no platform
    // minimize call, so the decision and state change are testable.
    let effect = cx.update(|cx| {
        entity.update(cx, |app, _| {
            app.handle_tray_action(TrayAction::MinimizeToTray)
        })
    });
    assert_eq!(effect, hardwarescope::tray::TrayEffect::Minimize);
    assert!(cx.update(|cx| entity.read(cx).minimize_to_tray));
    let pause =
        cx.update(|cx| entity.update(cx, |app, _| app.handle_tray_action(TrayAction::Pause)));
    assert_eq!(pause, hardwarescope::tray::TrayEffect::SetPaused(true));
    assert!(cx.update(|cx| entity.read(cx).view.paused));
}

#[gpui::test]
async fn compact_window_shares_the_main_entity(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    let compact =
        cx.update(|_, cx| cx.new(|cx| crate::ui::compact::CompactWindow::new(app.clone(), cx)));
    let main_id = cx.update(|_, _| app.entity_id());
    let shared_id = cx.update(|_, cx| compact.read(cx).shared_app().entity_id());
    assert_eq!(
        main_id, shared_id,
        "compact window must share the main entity"
    );

    // A state change made through the main window is visible through the
    // compact window's entity handle.
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.toggle_pause();
            cx.notify();
        });
    });
    assert!(cx.update(|_, cx| compact.read(cx).shared_app().read(cx).view.paused));
}

#[gpui::test]
async fn alert_metric_can_be_changed_from_the_interface(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "nav-SET");
    click(cx, "action-Add alert");
    let before = app.read_with(cx, |app, _| app.settings.alerts[0].metric);
    click(cx, "alert-metric-0");
    let after = app.read_with(cx, |app, _| app.settings.alerts[0].metric);
    assert_ne!(before, after, "the metric chip must change the rule");
}

#[gpui::test]
async fn recording_name_is_user_defined(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("rec.sqlite3");
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, _| {
        app.storage = Some(Storage::open(&database).unwrap());
        app.profile_owned = true;
        app.database_path = database;
    });
    click(cx, "nav-HIS");
    click(cx, "recording-name");
    for _ in 0.."Recording".len() {
        cx.simulate_keystrokes("backspace");
    }
    cx.simulate_input("Custom recording");
    // The recording lifecycle itself is covered by storage tests; here the
    // edited name is what must reach the persisted session.
    app.update(cx, |app, _| app.toggle_recording());
    app.update(cx, |app, _| app.toggle_recording());
    assert_eq!(
        app.read_with(cx, |app, _| app.sessions[0].label.clone()),
        "Custom recording"
    );
}

#[gpui::test]
async fn accessible_roles_and_labels_are_registered(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (_app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    let navigation = crate::ui::a11y::find("nav-OV").expect("navigation control");
    assert_eq!(navigation.role, "button");
    assert_eq!(navigation.label, "Overview");
    let search = crate::ui::a11y::find("global-search").expect("search control");
    assert_eq!(search.role, "text_input");
    assert_eq!(search.label, "Search");
    assert!(crate::ui::a11y::find("chip-DARK").is_some());
    assert!(
        crate::ui::a11y::find("chip-Pause").is_some()
            || crate::ui::a11y::find("chip-Resume").is_some()
    );

    // Switching language re-renders with localized accessible names.
    click(cx, "compact-LNG");
    let navigation =
        crate::ui::a11y::find("nav-OV").expect("navigation control after locale change");
    assert_eq!(navigation.label, "Prezentare");
}

#[gpui::test]
async fn shutdown_finalizes_recording(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("shutdown.sqlite3");
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    // No window: the entity is created directly, so dropping the last handle
    // deterministically runs the application's Drop implementation.
    let entity = cx.update(|cx| cx.new(|cx| test_app(settings, Snapshot::default(), cx)));
    cx.update(|cx| {
        entity.update(cx, |app, _| {
            app.storage = Some(Storage::open(&database).unwrap());
            app.profile_owned = true;
            app.database_path = database.clone();
            app.toggle_recording();
            assert!(app.recording.is_some());
        });
    });
    // Exercise the exact shutdown sequence used by Drop.
    cx.update(|cx| {
        entity.update(cx, |app, _| {
            app.shutdown_owned_work();
            assert!(app.recording.is_none());
            assert!(app.shutdown_errors.is_empty(), "{:?}", app.shutdown_errors);
        });
    });
    drop(entity);
    let storage = Storage::open_read_only(&database).unwrap();
    let sessions = storage.sessions().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(
        sessions[0].status,
        hardwarescope::storage::SessionStatus::Completed,
        "recording must be finalized on shutdown, not left active"
    );
}

#[gpui::test]
async fn shutdown_cancels_a_running_benchmark(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, _| {
        app.benchmark.workload = hardwarescope::benchmark::Workload::CpuInteger;
        app.benchmark.duration_s = 30;
        app.start_benchmark();
    });
    assert!(app.read_with(cx, |app, _| app.benchmark.running));
    let started = std::time::Instant::now();
    app.update(cx, |app, _| app.shutdown_owned_work());
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "shutdown must cancel the benchmark instead of waiting for it"
    );
    assert!(app.read_with(cx, |app, _| app.benchmark.handle.is_none()));
}

#[gpui::test]
async fn disconnected_workers_are_reported_not_left_running(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, _| {
        let (sender, receiver) =
            std::sync::mpsc::channel::<hardwarescope::benchmark::BenchmarkResult>();
        drop(sender);
        app.benchmark.receiver = Some(receiver);
        app.benchmark.running = true;

        let (sender, receiver) = std::sync::mpsc::channel::<HistoryQuery>();
        drop(sender);
        app.history_pending = Some((receiver, std::thread::spawn(|| {})));
        app.analysis.loading = true;
    });
    app.update(cx, |app, cx| {
        app.poll(cx);
    });
    assert!(!app.read_with(cx, |app, _| app.benchmark.running));
    assert!(app.read_with(cx, |app, _| app.benchmark.error.is_some()));
    assert!(!app.read_with(cx, |app, _| app.analysis.loading));
    assert!(app.read_with(cx, |app, _| app.analysis.error.is_some()));
}

#[gpui::test]
async fn shutdown_cancels_a_background_export(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = Arc::clone(&cancel);
    let handle = std::thread::spawn(move || {
        while !worker_cancel.load(std::sync::atomic::Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    app.update(cx, |app, _| {
        app.export_cancel = Some(cancel);
        app.export_handle = Some(handle);
    });
    let started = std::time::Instant::now();
    app.update(cx, |app, _| app.shutdown_owned_work());
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "shutdown must cancel and join the export worker"
    );
}

#[gpui::test]
async fn shutdown_cancels_a_history_worker(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    let flag = Arc::new(AtomicBool::new(false));
    let worker_flag = Arc::clone(&flag);
    let handle = std::thread::spawn(move || {
        while !worker_flag.load(std::sync::atomic::Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    app.update(cx, |app, _| {
        app.history_cancel = Arc::clone(&flag);
        let (_sender, receiver) = std::sync::mpsc::channel::<HistoryQuery>();
        app.history_pending = Some((receiver, handle));
    });
    let started = std::time::Instant::now();
    app.update(cx, |app, _| app.shutdown_owned_work());
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "shutdown must signal and join the history worker"
    );
    assert!(app.read_with(cx, |app, _| app.history_pending.is_none()));
}

#[gpui::test]
async fn shutdown_joins_a_backup_worker(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    std::fs::create_dir_all(&profile).unwrap();
    Settings::default()
        .save_to(&profile.join("settings.json"))
        .unwrap();
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, _| {
        app.profile_path = profile;
        app.start_profile_backup(dir.path().join("backups"));
    });
    assert!(app.read_with(cx, |app, _| app.export_handle.is_some()));
    let started = std::time::Instant::now();
    app.update(cx, |app, _| app.shutdown_owned_work());
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "shutdown must join the backup worker"
    );
    assert!(app.read_with(cx, |app, _| app.export_handle.is_none()));
}

#[gpui::test]
async fn soak_setup_opens_compact_window_and_starts_recording(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("soak.sqlite3");
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, _| {
        app.storage = Some(Storage::open(&database).unwrap());
        app.profile_owned = true;
        app.database_path = database;
    });
    app.update(cx, |app, cx| app.begin_soak(cx));
    cx.run_until_parked();
    assert_eq!(
        cx.update(|_, cx| cx.windows().len()),
        2,
        "compact window is open"
    );
    assert!(
        app.read_with(cx, |app, _| app.recording.is_some()),
        "safe recording is active"
    );
    // Do not call cx.quit() in the test: stop the recording and close cleanly.
    app.update(cx, |app, _| app.toggle_recording());
}

#[gpui::test]
async fn shutdown_joins_a_real_export_worker(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("real-export.sqlite3");
    let exports = dir.path().join("exports");
    let mut storage = Storage::open(&database).unwrap();
    let id = storage.start_session("export", 1, 1000).unwrap();
    let rows: Vec<hardwarescope::storage::SampleRow> = (0..5_000u64)
        .map(|index| hardwarescope::storage::SampleRow {
            metric_id: "cpu.usage".to_string(),
            timestamp_ms: index,
            value: Some(index as f64),
        })
        .collect();
    storage.insert_samples(id, &rows).unwrap();
    storage
        .finish_session(id, hardwarescope::storage::SessionStatus::Completed, 2)
        .unwrap();
    let sessions = storage.sessions().unwrap();
    let settings = Settings {
        language: Language::English,
        export_directory: Some(exports.clone()),
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, _| {
        app.database_path = database;
        app.storage = Some(storage);
        app.sessions = sessions;
        app.profile_owned = true;
    });
    app.update(cx, |app, _| app.export_session(id, ReportFormat::Csv));
    assert!(app.read_with(cx, |app, _| app.export_handle.is_some()));

    let started = std::time::Instant::now();
    app.update(cx, |app, _| app.shutdown_owned_work());
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "shutdown must join the real export worker in bounded time"
    );
    // The worker always reports an outcome; nothing is silently lost.
    let message = app.read_with(cx, |app, _| {
        app.pending_job
            .as_ref()
            .and_then(|receiver| receiver.recv_timeout(Duration::from_secs(2)).ok())
    });
    let message = message.expect("export must report success or failure");
    assert!(
        matches!(&message, JobOutcome::Exported(text) if text.starts_with("Exported"))
            || matches!(&message, JobOutcome::Failed(text) if text.starts_with("Export failed")),
        "unexpected export outcome"
    );
    // Either no file or one complete published file; never a staging leftover.
    let leftovers: Vec<String> = std::fs::read_dir(&exports)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        leftovers.iter().all(|name| !name.ends_with(".part")),
        "{leftovers:?}"
    );
}

#[gpui::test]
async fn shutdown_cancels_a_real_history_query(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("history-real.sqlite3");
    {
        let mut storage = Storage::open(&database).unwrap();
        let id = storage
            .start_session_with_metadata("large recording", "fixture", 0, 1000)
            .unwrap();
        let rows: Vec<hardwarescope::storage::SampleRow> = (0..50_000u64)
            .map(|index| hardwarescope::storage::SampleRow {
                metric_id: "cpu.usage".to_string(),
                timestamp_ms: index,
                value: Some(index as f64),
            })
            .collect();
        for chunk in rows.chunks(1000) {
            storage.insert_samples(id, chunk).unwrap();
        }
        storage
            .finish_session(id, hardwarescope::storage::SessionStatus::Completed, 60_000)
            .unwrap();
    }
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, _| {
        app.database_path = database;
        app.storage = Some(Storage::open_read_only(&app.database_path).unwrap());
        app.sessions = app.storage.as_ref().unwrap().sessions().unwrap();
    });
    app.update(cx, |app, _| app.open_recording(1));
    assert!(app.read_with(cx, |app, _| app.history_pending.is_some()));

    let started = std::time::Instant::now();
    app.update(cx, |app, _| app.shutdown_owned_work());
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "shutdown must cancel and join the real history query"
    );
    assert!(app.read_with(cx, |app, _| app.history_pending.is_none()));
}

#[gpui::test]
async fn process_details_show_cgroup_information(cx: &mut TestAppContext) {
    use hardwarescope::model::snapshot::ProcessSample;
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let self_pid = std::process::id();
    let snapshot = Snapshot {
        processes: vec![ProcessSample {
            pid: self_pid,
            name: "self".to_string(),
            start_time_s: Some(1.0),
            ..ProcessSample::default()
        }],
        process_fresh: true,
        ..Snapshot::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, snapshot, cx));
    click(cx, "nav-PS");
    click(cx, "details-0");
    assert_eq!(
        app.read_with(cx, |app, _| app.view.selected_process.map(|(pid, _)| pid)),
        Some(self_pid)
    );
    let info = app
        .read_with(cx, |app, _| app.cgroup_info.clone())
        .expect("cgroup information");
    assert!(
        matches!(
            info.availability,
            hardwarescope::model::Availability::Available
                | hardwarescope::model::Availability::PermissionRestricted
        ),
        "unexpected availability: {:?}",
        info.availability
    );
}

#[gpui::test]
async fn hotplug_event_triggers_inventory_refresh(cx: &mut TestAppContext) {
    use hardwarescope::platform::linux::hotplug::HotplugMonitor;
    let watch = tempfile::tempdir().unwrap();
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, _| {
        app.hotplug = Some(
            HotplugMonitor::start(&[watch.path().to_path_buf()], Duration::from_millis(50))
                .unwrap(),
        );
    });
    std::fs::write(watch.path().join("new-device"), b"x").unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        app.update(cx, |app, cx| {
            app.poll(cx);
        });
        if app.read_with(cx, |app, _| app.inventory_pending.is_some()) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "hotplug event did not start a refresh"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // Let the refresh finish so the worker is not left running.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        app.update(cx, |app, cx| {
            app.poll(cx);
        });
        if app.read_with(cx, |app, _| app.inventory_pending.is_none()) {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[gpui::test]
async fn repeated_suites_and_variability_are_available_in_the_ui(cx: &mut TestAppContext) {
    use hardwarescope::benchmark::{BenchmarkConfig, BenchmarkLimits, Workload, run_benchmark};
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    let result = run_benchmark(
        &BenchmarkConfig {
            workload: Workload::CpuInteger,
            duration: Duration::from_millis(10),
            ..Default::default()
        },
        &BenchmarkLimits::default(),
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicU8::new(0)),
    );
    app.update(cx, |app, _| {
        app.benchmark.results = vec![result.clone(), result];
    });
    let summary = app.read_with(cx, |app, _| app.variability_summary());
    assert_eq!(summary.len(), 1);
    assert_eq!(summary[0].1.samples, 2);

    click(cx, "nav-BEN");
    let before = app.read_with(cx, |app, _| app.settings.benchmark_suites.len());
    let steps = app.read_with(cx, |app, _| {
        app.settings.benchmark_suites[app.settings.selected_suite]
            .steps
            .len()
    });
    click(cx, "suite-repeat");
    assert_eq!(
        app.read_with(cx, |app, _| app.settings.benchmark_suites.len()),
        before + 1
    );
    let repeated = app.read_with(cx, |app, _| {
        let suite = &app.settings.benchmark_suites[app.settings.selected_suite];
        (suite.name.clone(), suite.steps.len())
    });
    assert!(repeated.0.contains("x3"));
    assert_eq!(
        repeated.1,
        (steps * 3).min(hardwarescope::bench_suite::BenchmarkSuite::MAX_STEPS)
    );
}

#[gpui::test]
async fn alert_binding_can_be_cycled_from_the_interface(cx: &mut TestAppContext) {
    use hardwarescope::model::snapshot::{SensorCategory, SensorReading};
    use hardwarescope::model::{Availability, Unit};
    let snapshot = Snapshot {
        sensors: vec![SensorReading {
            id: "chip:temp:Tctl".to_string(),
            chip: "chip".to_string(),
            device: None,
            label: "Tctl".to_string(),
            category: SensorCategory::Temperature,
            unit: Unit::Celsius,
            availability: Availability::Available,
            value: Some(70.0),
            source: "fixture".to_string(),
            timestamp_ms: 0,
        }],
        ..Snapshot::default()
    };
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, snapshot, cx));
    click(cx, "nav-SET");
    click(cx, "action-Add alert");
    click(cx, "alert-bind-0");
    assert_eq!(
        app.read_with(cx, |app, _| app.settings.alerts[0].sensor_id.clone()),
        Some("chip:temp:Tctl".to_string())
    );
    click(cx, "alert-bind-0");
    assert_eq!(
        app.read_with(cx, |app, _| app.settings.alerts[0].sensor_id.clone()),
        None
    );
}

#[gpui::test]
async fn range_statistics_follow_chart_zoom(cx: &mut TestAppContext) {
    use hardwarescope::history::SeriesPoint;
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, _| {
        app.analysis.series = vec![
            SeriesPoint {
                at_ms: 0,
                value: Some(1.0),
            },
            SeriesPoint {
                at_ms: 100_000,
                value: Some(5.0),
            },
            SeriesPoint {
                at_ms: 200_000,
                value: None,
            },
            SeriesPoint {
                at_ms: 300_000,
                value: Some(9.0),
            },
        ];
    });
    let full = app
        .read_with(cx, |app, _| app.selected_range_statistics())
        .expect("full range statistics");
    assert_eq!(full.samples, 4);
    assert_eq!(full.valid, 3);
    assert_eq!(full.missing, 1);
    assert_eq!(full.min, Some(1.0));
    assert_eq!(full.max, Some(9.0));

    app.update(cx, |app, _| {
        app.handle_chart_event(
            "history-analysis:test",
            crate::ui::charts::ChartEvent::ZoomIn {
                full: crate::ui::charts::TimeRange::new(0, 300_000),
            },
        );
    });
    let zoomed = app
        .read_with(cx, |app, _| app.selected_range_statistics())
        .expect("zoomed statistics");
    assert!(
        zoomed.samples < full.samples,
        "zoom narrows the exact range"
    );
    assert!(
        zoomed.max.unwrap_or(0.0) < full.max.unwrap()
            || zoomed.min.unwrap_or(0.0) > full.min.unwrap(),
        "the selection is a strict subset"
    );
}

#[gpui::test]
async fn sensor_chip_filter_narrows_the_table_from_the_ui(cx: &mut TestAppContext) {
    use hardwarescope::model::snapshot::{SensorCategory, SensorReading};
    use hardwarescope::model::{Availability, Unit};
    let reading = |id: &str, chip: &str| SensorReading {
        id: id.to_string(),
        chip: chip.to_string(),
        device: None,
        label: format!("{chip} sensor"),
        category: SensorCategory::Temperature,
        unit: Unit::Celsius,
        availability: Availability::Available,
        value: Some(40.0),
        source: "fixture".to_string(),
        timestamp_ms: 1,
    };
    let snapshot = Snapshot {
        sensors: vec![reading("a", "coretemp"), reading("b", "nvme")],
        ..Snapshot::default()
    };
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, snapshot, cx));
    click(cx, "nav-SNS");
    click(cx, "chip-filter-coretemp");
    assert_eq!(
        app.read_with(cx, |app, _| app.view.sensor_chip_filter.clone()),
        Some("coretemp".to_string())
    );
    assert_eq!(
        app.read_with(cx, |app, _| app
            .view
            .visible_sensors(&app.snapshot.sensors)
            .len()),
        1
    );
    click(cx, "chip-filter-clear");
    assert_eq!(
        app.read_with(cx, |app, _| app.view.sensor_chip_filter.clone()),
        None
    );
    assert_eq!(
        app.read_with(cx, |app, _| app
            .view
            .visible_sensors(&app.snapshot.sensors)
            .len()),
        2
    );
}

#[gpui::test]
async fn compact_metrics_can_be_selected_in_settings(cx: &mut TestAppContext) {
    use hardwarescope::config::CompactMetric;
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "nav-SET");
    assert!(app.read_with(cx, |app, _| {
        app.settings
            .compact_metrics
            .contains(&CompactMetric::Network)
    }));
    click(cx, "compact-metric-network");
    assert!(!app.read_with(cx, |app, _| {
        app.settings
            .compact_metrics
            .contains(&CompactMetric::Network)
    }));
    click(cx, "compact-metric-network");
    assert!(app.read_with(cx, |app, _| {
        app.settings
            .compact_metrics
            .contains(&CompactMetric::Network)
    }));
}

#[gpui::test]
async fn correlations_enter_the_timeline_once_while_active(cx: &mut TestAppContext) {
    use hardwarescope::model::snapshot::{
        CoreThrottle, CpuSample, SensorCategory, SensorReading, ThrottleSample,
    };
    use hardwarescope::model::{Availability, Unit};
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    let snapshot = Snapshot {
        cpu: CpuSample {
            total_usage_percent: Some(95.0),
            ..CpuSample::default()
        },
        sensors: vec![SensorReading {
            id: "k10temp:temp:Tctl".to_string(),
            chip: "k10temp".to_string(),
            device: None,
            label: "Tctl".to_string(),
            category: SensorCategory::Temperature,
            unit: Unit::Celsius,
            availability: Availability::Available,
            value: Some(90.0),
            source: "fixture".to_string(),
            timestamp_ms: 0,
        }],
        throttling: ThrottleSample {
            availability: Availability::Available,
            per_core: vec![CoreThrottle {
                id: 0,
                count: 2,
                delta: Some(1),
            }],
            package_count: Some(2),
            package_delta: Some(1),
        },
        ..Snapshot::default()
    };
    app.update(cx, |app, _| {
        app.ingest(snapshot.clone());
        app.ingest(snapshot);
    });
    let events = app.read_with(cx, |app, _| app.timeline.search("correlation").len());
    assert_eq!(events, 1, "the active correlation is not duplicated");
}

#[gpui::test]
async fn topology_workspace_filters_and_refreshes_health(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "nav-TOP");
    assert_eq!(app.read_with(cx, |app, _| app.view.page), Page::Topology);
    click(cx, "topology-filter-cpu");
    assert_eq!(
        app.read_with(cx, |app, _| app.view.topology_filter),
        Some(hardwarescope::topology::TopologyKind::Cpu)
    );
    click(cx, "topology-health-refresh");
    assert!(app.read_with(cx, |app, _| app.health_profile.is_some()));
}

#[gpui::test]
async fn health_history_compares_two_persisted_profiles(cx: &mut TestAppContext) {
    use hardwarescope::health::{ComponentHealth, ComponentKind, HealthProfile, HealthState};

    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    let storage = Storage::in_memory().unwrap();
    let older = HealthProfile::new(
        1_000,
        None,
        "0.8.0",
        vec![
            ComponentHealth::new("cpu", ComponentKind::Cpu, "CPU").with_state(HealthState::Healthy),
        ],
    );
    let newer = HealthProfile::new(
        2_000,
        None,
        "0.8.0",
        vec![
            ComponentHealth::new("cpu", ComponentKind::Cpu, "CPU")
                .with_state(HealthState::Attention),
        ],
    );
    let older_id = storage.save_health_profile(&older).unwrap();
    let newer_id = storage.save_health_profile(&newer).unwrap();
    app.update(cx, |app, cx| {
        app.storage = Some(storage);
        app.profile_owned = true;
        app.reload_health_profiles();
        cx.notify();
    });
    click(cx, "nav-TOP");
    click(cx, "health-a-1");
    assert_eq!(
        app.read_with(cx, |app, _| app.health_ui.before),
        Some(older_id)
    );
    click(cx, "health-b-0");
    assert_eq!(
        app.read_with(cx, |app, _| app.health_ui.after),
        Some(newer_id)
    );
    click(cx, "health-compare");
    let comparison = app
        .read_with(cx, |app, _| app.health_ui.comparison.clone())
        .expect("comparison");
    assert_eq!(comparison.from_state, HealthState::Healthy);
    assert_eq!(comparison.to_state, HealthState::Attention);
    assert!(comparison.components.iter().any(|component| {
        component.id == "cpu" && component.change == hardwarescope::health::HealthChange::Worsened
    }));
}

#[gpui::test]
async fn an_exported_incident_can_be_imported(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let settings = Settings {
        language: Language::English,
        export_directory: Some(directory.path().to_path_buf()),
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, _| {
        let event = hardwarescope::incident::IncidentEvent::new(
            1_000,
            hardwarescope::incident::EventCategory::Thermal,
            hardwarescope::incident::IncidentSeverity::Warning,
            "investigation.event.thermal",
            hardwarescope::incident::Provenance::live("test"),
        );
        let id = app.incident_store.ingest(event).incident_id;
        app.select_incident(&id);
        app.export_incident_bundle();
        let exported: Vec<_> = std::fs::read_dir(directory.path())
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .collect();
        assert_eq!(exported.len(), 1, "{}", app.status_message);

        app.incident_store = hardwarescope::incident::IncidentStore::new(8);
        app.import_evidence_file(&exported[0]).unwrap();
        assert_eq!(app.incident_store.get(&id).unwrap().events.len(), 1);
    });
}

#[gpui::test]
async fn recorded_power_and_temperature_are_shown_and_exported_with_an_incident(
    cx: &mut TestAppContext,
) {
    use hardwarescope::energy::{Measurement, MeasurementDomain, MeasurementProvenance};
    use hardwarescope::storage::SampleRow;

    const START: u64 = 6_000_000;
    const METRIC: &str = "k10temp:sensor.category.temperature:Tctl";
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("history.sqlite3");
    let mut storage = Storage::open(&database).unwrap();
    let session = storage
        .start_session("test", START - 300_000, 1_000)
        .unwrap();
    let samples: Vec<SampleRow> = (0..600)
        .map(|second| SampleRow {
            metric_id: METRIC.into(),
            timestamp_ms: START - 300_000 + second * 1_000,
            value: Some(if second < 300 { 50.0 } else { 90.0 }),
        })
        .collect();
    storage.insert_samples(session, &samples).unwrap();
    let measurements: Vec<Measurement> = (0..5)
        .map(|minute| {
            Measurement::power(
                MeasurementDomain::cpu_package(),
                Some(20.0),
                START + minute * 60_000,
                MeasurementProvenance::new("test", "test", None),
            )
        })
        .collect();
    storage.save_energy_measurements(&measurements).unwrap();

    let settings = Settings {
        language: Language::English,
        export_directory: Some(directory.path().to_path_buf()),
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, cx| {
        app.storage = Some(storage);
        app.database_path = database;
        // Saved by an earlier run and selected by the start, without a click.
        let incident = hardwarescope::assistant::single_event_incident(
            hardwarescope::incident::IncidentEvent::new(
                START,
                hardwarescope::incident::EventCategory::Thermal,
                hardwarescope::incident::IncidentSeverity::Warning,
                "investigation.event.thermal",
                hardwarescope::incident::Provenance::live("test"),
            ),
        );
        app.save_incident(&incident);
        app.restore_incidents();
        cx.notify();
    });
    click(cx, "nav-INV");
    assert_eq!(
        app.read_with(cx, |app, _| app.view.page),
        Page::Investigation
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while app.read_with(cx, |app, _| {
        app.investigation.context.state == query::QueryState::Loading
    }) {
        app.update(cx, |app, cx| {
            app.poll(cx);
        });
        assert!(std::time::Instant::now() < deadline, "context not loaded");
        std::thread::sleep(Duration::from_millis(5));
    }
    app.read_with(cx, |app, _| {
        let rows = &app.investigation.context_rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].change(), Some(40.0));
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("incident-context").is_some());

    app.update(cx, |app, _| app.export_incident_bundle());
    let status = app.read_with(cx, |app, _| app.status_message.clone());
    let file = std::fs::read_dir(directory.path())
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.extension()
                .is_some_and(|extension| extension == "hseb")
        })
        .unwrap_or_else(|| panic!("no exported bundle: {status}"));
    let bundle =
        hardwarescope::evidence::EvidenceBundle::from_bytes(&std::fs::read(file).unwrap()).unwrap();
    let energy = bundle.payload.diagnostics.unwrap().energy.unwrap();
    assert_eq!(energy.domains[0].average_power_watts, Some(20.0));
    assert_eq!(bundle.payload.series.len(), 1);
    assert_eq!(bundle.payload.series[0].metric_id, METRIC);
    // Constant values are reduced to one point per interval.
    let points = &bundle.payload.series[0].points;
    assert!(
        points.len() > 100 && points.len() <= 600,
        "{}",
        points.len()
    );
    assert_eq!(points.first().unwrap().value, Some(50.0));
    assert_eq!(points.last().unwrap().value, Some(90.0));
}

#[cfg(unix)]
#[gpui::test]
async fn local_inference_result_is_validated_in_the_workspace(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;

    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    let evidence_id = app.update(cx, |app, cx| {
        let event = hardwarescope::incident::IncidentEvent::new(
            1_000,
            hardwarescope::incident::EventCategory::Thermal,
            hardwarescope::incident::IncidentSeverity::Warning,
            "investigation.event.thermal",
            hardwarescope::incident::Provenance::live("test"),
        )
        .with_component("cpu0")
        .with_evidence(hardwarescope::incident::Evidence::new(
            hardwarescope::incident::EvidenceClass::MeasuredObservation,
            1_000,
            "test",
            "package temperature high",
        ));
        let change = app.incident_store.ingest(event);
        app.select_incident(&change.incident_id);
        cx.notify();
        app.incident_store.get(&change.incident_id).unwrap().events[0].evidence[0]
            .id
            .clone()
    });

    let directory = tempfile::tempdir().unwrap();
    let adapter = directory.path().join("adapter.sh");
    std::fs::write(
        &adapter,
        format!(
            "#!/bin/sh\ncat >/dev/null\nprintf '%s' '{{\"statements\":[{{\"text\":\"observed\",\"evidence\":[\"{evidence_id}\"],\"classification\":\"measured_observation\"}}]}}'\n"
        ),
    )
    .unwrap();
    let mut permissions = std::fs::metadata(&adapter).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&adapter, permissions).unwrap();

    app.update(cx, |app, _| {
        app.settings.local_inference_command = Some(adapter);
        app.run_local_inference();
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while app.read_with(cx, |app, _| app.investigation.local_running) {
        app.update(cx, |app, cx| {
            app.poll(cx);
        });
        assert!(
            std::time::Instant::now() < deadline,
            "local inference did not finish"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let result = app
        .read_with(cx, |app, _| app.investigation.local_result.clone())
        .expect("local result");
    assert_eq!(result.unwrap().statements.len(), 1);
}

#[gpui::test]
async fn benchmark_telemetry_windows_open_in_investigation(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    app.update(cx, |app, cx| {
        let config = BenchmarkConfig {
            duration: Duration::from_millis(10),
            ..BenchmarkConfig::default()
        };
        let limits = BenchmarkLimits {
            max_duration: Duration::from_millis(100),
            ..BenchmarkLimits::default()
        };
        let mut result = run_benchmark(
            &config,
            &limits,
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicU8::new(0)),
        );
        result.started_at_ms = 10_000;
        result.telemetry = Some(BenchmarkTelemetryLink {
            session_id: 1,
            start_ms: 10_000,
            end_ms: 20_000,
            warmup_end_ms: None,
        });
        app.benchmark.results = vec![result];
        app.analysis.session_id = Some(1);
        app.analysis.selected_metric = Some("cpu.temperature".to_string());
        app.analysis.series = (0..=30)
            .map(|index| hardwarescope::history::SeriesPoint {
                at_ms: index * 1_000,
                value: Some(40.0 + index as f64),
            })
            .collect();
        // The result-card chip sits below the harness hit-test area; drive the
        // same workflow method while still asserting the rendered GPUI result.
        app.open_benchmark_investigation(0);
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(
        app.read_with(cx, |app, _| app.view.page),
        Page::Investigation
    );
    assert!(app.read_with(cx, |app, _| app.investigation.benchmark_window.is_some()));
    assert!(cx.debug_bounds("benchmark-window-before").is_some());
    assert!(cx.debug_bounds("benchmark-window-during").is_some());
    assert!(cx.debug_bounds("benchmark-window-after").is_some());
}

#[gpui::test]
async fn investigation_incident_card_activates_from_keyboard(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "nav-INV");
    app.update(cx, |app, cx| {
        let change = app.incident_store.ingest(
            hardwarescope::incident::IncidentEvent::new(
                1_000,
                hardwarescope::incident::EventCategory::Thermal,
                hardwarescope::incident::IncidentSeverity::Warning,
                "investigation.event.thermal",
                hardwarescope::incident::Provenance::live("test"),
            )
            .with_component("cpu0"),
        );
        app.select_incident(&change.incident_id);
        cx.notify();
    });
    cx.run_until_parked();
    let focus = app.read_with(cx, |app, _| app.investigation.incident_focus.clone());
    cx.update(|window, cx| {
        window.focus(&focus, cx);
    });
    cx.simulate_keystrokes("enter");
    assert!(app.read_with(cx, |app, _| app.investigation.message.is_some()));
}

#[gpui::test]
async fn investigation_workspace_opens_and_acknowledges(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let (app, cx) = cx.add_window_view(|_, cx| test_app(settings, Snapshot::default(), cx));
    click(cx, "nav-INV");
    assert_eq!(
        app.read_with(cx, |app, _| app.view.page),
        Page::Investigation
    );

    let incident_id = app.update(cx, |app, cx| {
        let change = app.incident_store.ingest(
            hardwarescope::incident::IncidentEvent::new(
                1_000,
                hardwarescope::incident::EventCategory::Thermal,
                hardwarescope::incident::IncidentSeverity::Warning,
                "investigation.event.thermal",
                hardwarescope::incident::Provenance::live("test"),
            )
            .with_component("cpu0"),
        );
        app.select_incident(&change.incident_id);
        cx.notify();
        change.incident_id
    });
    cx.run_until_parked();
    click(cx, "inv-ack");
    assert_eq!(
        app.read_with(cx, |app, _| {
            app.incident_store
                .get(&incident_id)
                .map(|incident| incident.status)
        }),
        Some(hardwarescope::incident::ResolutionStatus::Acknowledged)
    );
}

#[gpui::test]
async fn extra_comparison_is_bounded_and_excludes_primary(cx: &mut TestAppContext) {
    let settings = Settings {
        language: Language::English,
        ..Settings::default()
    };
    let entity = cx.update(|cx| cx.new(|cx| test_app(settings, Snapshot::default(), cx)));
    cx.update(|cx| {
        entity.update(cx, |app, _| {
            app.analysis.session_id = Some(1);
            app.analysis.compare_session_id = Some(2);
            app.toggle_extra_comparison(3);
            app.toggle_extra_comparison(4);
            // Bounded: a third extra evicts the oldest.
            app.toggle_extra_comparison(5);
        });
    });
    assert_eq!(
        cx.update(|cx| entity.read(cx).analysis.extra_compare_ids.clone()),
        vec![4, 5]
    );
    cx.update(|cx| {
        entity.update(cx, |app, _| {
            // The primary and the B recording are not extras.
            app.toggle_extra_comparison(1);
            app.toggle_extra_comparison(2);
        });
    });
    assert_eq!(
        cx.update(|cx| entity.read(cx).analysis.extra_compare_ids.clone()),
        vec![4, 5]
    );
}
