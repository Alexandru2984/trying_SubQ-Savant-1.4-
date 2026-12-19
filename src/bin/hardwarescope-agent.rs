//! HardwareScope headless telemetry agent.

use std::path::PathBuf;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use hardwarescope::fleet::agent::{Agent, AgentCounters, install_stop_handler};
use hardwarescope::fleet::benchmark_auth::{self, BenchmarkGrant};
use hardwarescope::fleet::config::AgentConfig;
use hardwarescope::fleet::protocol::BenchmarkJob;

#[derive(Parser)]
#[command(name = "hardwarescope-agent", version = hardwarescope::VERSION)]
struct Arguments {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Validate an agent configuration file.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Print the collectors this configuration enables.
    Capabilities {
        #[arg(long, default_value = "agent.json")]
        config: PathBuf,
    },
    /// Enroll this host with a single-use token.
    Enroll {
        #[arg(long, default_value = "agent.json")]
        config: PathBuf,
        #[arg(long)]
        token: String,
        #[arg(long)]
        name: Option<String>,
    },
    /// Run the agent in the foreground.
    Run {
        #[arg(long, default_value = "agent.json")]
        config: PathBuf,
    },
    /// Show local agent state without contacting the collector.
    Status {
        #[arg(long, default_value = "agent.json")]
        config: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Inspect or maintain the offline spool.
    Spool {
        #[command(subcommand)]
        command: SpoolCommand,
    },
    /// Write an example configuration with placeholders (never secrets).
    ExampleConfig {
        #[arg(long, default_value = "agent.example.json")]
        output: PathBuf,
    },
    /// Local-owner authorization for remote benchmark requests.
    Benchmark {
        #[command(subcommand)]
        command: BenchmarkCommand,
    },
}

#[derive(Subcommand)]
enum BenchmarkCommand {
    /// Generate an Ed25519 owner key. The private key is written 0600.
    InitKey {
        #[arg(long)]
        private: PathBuf,
        #[arg(long)]
        public: Option<PathBuf>,
    },
    /// Show the benchmark request queued by the collector, if any.
    Inspect {
        #[arg(long, default_value = "agent.json")]
        config: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Review and sign one queued request, adding it to the local grant file.
    Authorize {
        #[arg(long, default_value = "agent.json")]
        config: PathBuf,
        #[arg(long)]
        key: PathBuf,
        /// JSON file containing the request (from `benchmark inspect --json`).
        #[arg(long)]
        request: PathBuf,
        /// Required after reviewing the request details.
        #[arg(long)]
        confirm: bool,
    },
}

#[derive(Subcommand)]
enum ConfigCommand {
    Validate {
        #[arg(long, default_value = "agent.json")]
        config: PathBuf,
    },
}

#[derive(Subcommand)]
enum SpoolCommand {
    Inspect {
        #[arg(long, default_value = "agent.json")]
        config: PathBuf,
        #[arg(long)]
        json: bool,
    },
    ClearLossRecords {
        #[arg(long, default_value = "agent.json")]
        config: PathBuf,
    },
}

fn main() {
    let arguments = Arguments::parse();
    let code = match run(arguments) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("hardwarescope-agent: {error}");
            1
        }
    };
    std::process::exit(code);
}

fn run(arguments: Arguments) -> Result<(), String> {
    match arguments.command {
        Command::Config { command } => match command {
            ConfigCommand::Validate { config } => {
                let loaded = AgentConfig::load(&config).map_err(|error| error.to_string())?;
                println!(
                    "configuration OK: collector={} interval_ms={} spool_max_batches={} spool_max_bytes={}",
                    loaded.collector.address,
                    loaded.interval_ms,
                    loaded.spool_max_batches,
                    loaded.spool_max_bytes
                );
            }
        },
        Command::Capabilities { config } => {
            let loaded = AgentConfig::load(&config).map_err(|error| error.to_string())?;
            let selection = loaded.collectors;
            let mut names = Vec::new();
            for (enabled, name) in [
                (selection.cpu, "cpu"),
                (selection.memory, "memory"),
                (selection.storage, "storage"),
                (selection.network, "network"),
                (selection.filesystems, "filesystems"),
                (selection.sensors, "sensors"),
                (selection.battery, "battery"),
                (selection.gpu, "gpu"),
                (selection.processes, "processes"),
                (selection.docker, "docker"),
                (selection.systemd, "systemd"),
                (selection.service_checks, "service_checks"),
            ] {
                if enabled {
                    names.push(name);
                }
            }
            println!("{}", names.join(","));
        }
        Command::Enroll {
            config,
            token,
            name,
        } => {
            let mut loaded = AgentConfig::load(&config).map_err(|error| error.to_string())?;
            if let Some(name) = name {
                loaded.host_name = Some(name);
            }
            let mut agent = Agent::load(loaded, Arc::new(AgentCounters::default()))
                .map_err(|error| error.to_string())?;
            agent.enroll(&token).map_err(|error| error.to_string())?;
            println!("enrolled host {}", agent.host_id());
        }
        Command::Run { config } => {
            let loaded = AgentConfig::load(&config).map_err(|error| error.to_string())?;
            let mut agent = Agent::load(loaded, Arc::new(AgentCounters::default()))
                .map_err(|error| error.to_string())?;
            let stop = install_stop_handler();
            agent.run(stop).map_err(|error| error.to_string())?;
        }
        Command::Status { config, json } => {
            let loaded = AgentConfig::load(&config).map_err(|error| error.to_string())?;
            let agent = Agent::load(loaded, Arc::new(AgentCounters::default()))
                .map_err(|error| error.to_string())?;
            let metrics = agent.metrics();
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "host_id": agent.host_id(),
                        "instance_id": agent.instance_id(),
                        "session_id": agent.session_id(),
                        "enrolled": agent.is_enrolled(),
                        "spool_batches": metrics.spool_batches,
                        "spool_bytes": metrics.spool_bytes,
                        "sent_batches": metrics.sent_batches,
                        "retried_batches": metrics.retried_batches,
                        "dropped_batches": metrics.dropped_batches,
                    })
                );
            } else {
                println!("host_id:        {}", agent.host_id());
                println!("instance_id:    {}", agent.instance_id());
                println!("session_id:     {}", agent.session_id());
                println!("enrolled:       {}", agent.is_enrolled());
                println!("spool batches:  {}", metrics.spool_batches);
                println!("spool bytes:    {}", metrics.spool_bytes);
            }
        }
        Command::Spool { command } => match command {
            SpoolCommand::Inspect { config, json } => {
                let loaded = AgentConfig::load(&config).map_err(|error| error.to_string())?;
                let agent = Agent::load(loaded, Arc::new(AgentCounters::default()))
                    .map_err(|error| error.to_string())?;
                let metrics = agent.metrics();
                if json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "batches": metrics.spool_batches,
                            "bytes": metrics.spool_bytes,
                            "lost_batches": metrics.dropped_batches,
                        })
                    );
                } else {
                    println!("batches: {}", metrics.spool_batches);
                    println!("bytes:   {}", metrics.spool_bytes);
                }
            }
            SpoolCommand::ClearLossRecords { config } => {
                let loaded = AgentConfig::load(&config).map_err(|error| error.to_string())?;
                let agent = Agent::load(loaded, Arc::new(AgentCounters::default()))
                    .map_err(|error| error.to_string())?;
                let removed = agent
                    .clear_loss_records()
                    .map_err(|error| error.to_string())?;
                println!("removed {removed} loss record(s)");
            }
        },
        Command::ExampleConfig { output } => {
            let example = serde_json::json!({
                "collector": {
                    "address": "127.0.0.1:8787",
                    "server_name": "localhost",
                    "ca_certificate": "/etc/hardwarescope/ca.pem"
                },
                "identity_file": "/var/lib/hardwarescope-agent/identity.json",
                "credential_file": "/var/lib/hardwarescope-agent/credential.json",
                "spool_dir": "/var/lib/hardwarescope-agent/spool",
                "host_name": "server-1",
                "host_group": "homelab",
                "host_environment": "production",
                "host_role": "server",
                "host_tags": [],
                "interval_ms": 1000,
                "batch_max_samples": 512,
                "spool_max_batches": 2000,
                "spool_max_bytes": 67108864,
                "spool_max_age_ms": 86400000,
                "retry": {"initial_ms": 500, "max_ms": 60000, "max_retries": 0},
                "collectors": {
                    "cpu": true, "memory": true, "storage": true, "network": true,
                    "filesystems": true, "sensors": true, "battery": true,
                    "gpu": false, "processes": false, "docker": false,
                    "systemd": false, "service_checks": true
                },
                "docker": {"enabled": false, "socket": "/var/run/docker.sock", "max_containers": 64},
                "systemd": {"enabled": false, "units": []},
                "service_checks": [],
                "connect_timeout_ms": 10000,
                "remote_benchmark": {
                    "enabled": false,
                    "owner_public_key": null,
                    "authorization_file": "/var/lib/hardwarescope-agent/benchmark-grants.json",
                    "used_grants_file": "/var/lib/hardwarescope-agent/benchmark-used.json",
                    "max_duration_ms": 30000,
                    "max_threads": 4,
                    "max_storage_bytes": 67108864,
                    "allowed_workloads": [],
                    "storage_dir": null
                }
            });
            let text = serde_json::to_string_pretty(&example).map_err(|error| error.to_string())?;
            std::fs::write(&output, text).map_err(|error| error.to_string())?;
            println!("wrote {}", output.display());
        }
        Command::Benchmark { command } => match command {
            BenchmarkCommand::InitKey { private, public } => {
                let public_key = hardwarescope::fleet::benchmark_auth::generate_owner_key(&private)
                    .map_err(|error| error.to_string())?;
                match public {
                    Some(path) => {
                        std::fs::write(&path, format!("{public_key}\n"))
                            .map_err(|error| error.to_string())?;
                        println!("public key written to {}: {public_key}", path.display());
                    }
                    None => println!("{public_key}"),
                }
            }
            BenchmarkCommand::Inspect { config, json } => {
                let loaded = AgentConfig::load(&config).map_err(|error| error.to_string())?;
                let mut agent = Agent::load(loaded, Arc::new(AgentCounters::default()))
                    .map_err(|error| error.to_string())?;
                let pending = agent
                    .fetch_pending_benchmark()
                    .map_err(|error| error.to_string())?;
                match pending {
                    Some(job) if json => println!(
                        "{}",
                        serde_json::to_string_pretty(&job).map_err(|error| error.to_string())?
                    ),
                    Some(job) => {
                        println!("request:  {}", job.request_id);
                        println!("workload: {}", job.workload);
                        println!("duration: {} ms", job.duration_ms);
                        println!("threads:  {}", job.threads);
                        println!("expires:  {}", job.expires_at_ms);
                        println!("nonce:    {}", job.nonce);
                    }
                    None => println!("no pending benchmark request"),
                }
            }
            BenchmarkCommand::Authorize {
                config,
                key,
                request,
                confirm,
            } => {
                let loaded = AgentConfig::load(&config).map_err(|error| error.to_string())?;
                let metadata = std::fs::metadata(&request).map_err(|error| error.to_string())?;
                if metadata.len() > 64 * 1024 {
                    return Err("request file is larger than 64 KiB".into());
                }
                let bytes = std::fs::read(&request).map_err(|error| error.to_string())?;
                let job: BenchmarkJob =
                    serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
                println!("About to authorize a bounded local benchmark:");
                println!("  request:  {}", job.request_id);
                println!("  workload: {}", job.workload);
                println!("  duration: {} ms", job.duration_ms);
                println!("  threads:  {}", job.threads);
                println!("  expires:  {}", job.expires_at_ms);
                println!("  nonce:    {}", job.nonce);
                if !confirm {
                    return Err("review the request and re-run with --confirm".into());
                }
                let signing = hardwarescope::fleet::benchmark_auth::load_signing_key(&key)
                    .map_err(|error| error.to_string())?;
                let grant = BenchmarkGrant::sign(&job, &signing);
                benchmark_auth::append_grant(&loaded.remote_benchmark.authorization_file, grant)
                    .map_err(|error| error.to_string())?;
                println!(
                    "grant recorded in {}",
                    loaded.remote_benchmark.authorization_file.display()
                );
            }
        },
    }
    Ok(())
}
