//! Authenticated management API: benchmark submission and cancellation.
//!
//! Real TLS on loopback, temporary database and token files. Submission only
//! queues a request; local-owner authorization remains mandatory.

use std::sync::Arc;
use std::time::Duration;

use hardwarescope::fleet::collector;
use hardwarescope::fleet::config::{CollectorConfig, load_or_create_master_key};
use hardwarescope::fleet::management::{ManagementClient, ManagementRequest, ensure_token_file};
use hardwarescope::fleet::protocol::HostRegistration;
use hardwarescope::fleet::storage::FleetStorage;
use tempfile::TempDir;

const HOST: &str = "h_99999999999999999999999999999999";

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

struct Harness {
    _directory: TempDir,
    handle: collector::CollectorHandle,
    storage: Arc<FleetStorage>,
    client: ManagementClient,
}

impl Harness {
    fn start(rate_limit: u32) -> Self {
        let directory = TempDir::new().unwrap();
        let data = directory.path().join("collector");
        let token_file = directory.path().join("management.token");
        ensure_token_file(&token_file).unwrap();
        let config = CollectorConfig {
            listen: format!("127.0.0.1:{}", free_port()),
            data_dir: data.clone(),
            management: hardwarescope::fleet::management::ManagementConfig {
                enabled: true,
                listen: format!("127.0.0.1:{}", free_port()),
                token_file: Some(token_file.clone()),
                requests_per_minute: rate_limit,
            },
            ..CollectorConfig::default()
        };
        let storage = Arc::new(FleetStorage::open(&config.database_path()).unwrap());
        storage
            .upsert_host(
                &HostRegistration {
                    display_name: "managed".into(),
                    group: "prod".into(),
                    ..Default::default()
                },
                HOST,
                1,
                hardwarescope::fleet::protocol::now_ms(),
            )
            .unwrap();
        let master = load_or_create_master_key(&config.master_key_path()).unwrap();
        let handle = collector::start(config.clone(), Arc::clone(&storage), master).unwrap();
        let address = handle.management_address().expect("management endpoint");
        let client = ManagementClient {
            address: address.to_string(),
            server_name: "localhost".into(),
            ca_certificate: config.pki_paths().ca_certificate,
            token_file,
            timeout: Duration::from_secs(5),
        };
        Self {
            _directory: directory,
            handle,
            storage,
            client,
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.handle.shutdown();
    }
}

#[test]
fn submit_list_cancel_and_no_implicit_authorization() {
    let harness = Harness::start(120);
    let status = harness.client.call(&ManagementRequest::Status).unwrap();
    let data = status.data.unwrap();
    assert_eq!(data["local_owner_authorization_required"], true);
    assert_eq!(data["remote_gpu_benchmarks"], false);

    let response = harness
        .client
        .call(&ManagementRequest::SubmitBenchmark {
            host_id: HOST.into(),
            workload: "cpu_integer".into(),
            duration_ms: 200,
            threads: 1,
            storage_file_bytes: 0,
            ttl_ms: 60_000,
        })
        .unwrap();
    let request_id = response.data.unwrap()["request_id"]
        .as_str()
        .unwrap()
        .to_string();
    // Queued, not authorized: the agent still needs the owner's grant.
    let pending = harness
        .storage
        .pending_benchmark(HOST, hardwarescope::fleet::protocol::now_ms())
        .unwrap()
        .expect("pending request");
    assert_eq!(pending.request_id, request_id);
    let rows = harness.storage.benchmark_requests(Some(HOST), 10).unwrap();
    assert_eq!(rows[0].status, "pending");

    let list = harness
        .client
        .call(&ManagementRequest::ListBenchmarks {
            host_id: Some(HOST.into()),
            limit: 10,
        })
        .unwrap();
    assert_eq!(list.data.unwrap().as_array().unwrap().len(), 1);

    harness
        .client
        .call(&ManagementRequest::CancelBenchmark {
            request_id: request_id.clone(),
        })
        .unwrap();
    assert!(
        harness
            .storage
            .pending_benchmark(HOST, hardwarescope::fleet::protocol::now_ms())
            .unwrap()
            .is_none()
    );
    assert_eq!(
        harness.storage.benchmark_requests(Some(HOST), 10).unwrap()[0].status,
        "cancelled"
    );
    // A second cancellation is rejected, never treated as a new job.
    assert!(
        harness
            .client
            .call(&ManagementRequest::CancelBenchmark { request_id })
            .is_err()
    );
}

#[test]
fn unauthorized_and_invalid_requests_are_rejected() {
    let harness = Harness::start(120);
    let wrong_token = harness._directory.path().join("wrong.token");
    std::fs::write(&wrong_token, "hsm_wrong\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&wrong_token, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let unauthorized = ManagementClient {
        token_file: wrong_token,
        ..harness.client.clone()
    };
    let error = unauthorized.call(&ManagementRequest::Status).unwrap_err();
    assert!(error.to_string().contains("unauthorized"), "{error}");

    let unknown_host = harness
        .client
        .call(&ManagementRequest::SubmitBenchmark {
            host_id: "h_00000000000000000000000000000000".into(),
            workload: "cpu_integer".into(),
            duration_ms: 200,
            threads: 1,
            storage_file_bytes: 0,
            ttl_ms: 60_000,
        })
        .unwrap_err();
    assert!(
        unknown_host.to_string().contains("not enrolled"),
        "{unknown_host}"
    );

    // GPU workloads are rejected before any network call.
    let gpu = harness
        .client
        .call(&ManagementRequest::SubmitBenchmark {
            host_id: HOST.into(),
            workload: "gpu_vector_add".into(),
            duration_ms: 200,
            threads: 1,
            storage_file_bytes: 0,
            ttl_ms: 60_000,
        })
        .unwrap_err();
    assert!(gpu.to_string().contains("GPU"), "{gpu}");
}

#[test]
fn management_rate_limit_is_enforced() {
    let harness = Harness::start(1);
    harness.client.call(&ManagementRequest::Status).unwrap();
    let error = harness.client.call(&ManagementRequest::Status).unwrap_err();
    assert!(error.to_string().contains("rate limited"), "{error}");
}
