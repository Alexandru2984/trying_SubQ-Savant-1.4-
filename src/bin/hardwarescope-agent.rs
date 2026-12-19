//! HardwareScope headless telemetry agent.

use std::path::PathBuf;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use hardwarescope::fleet::agent::{Agent, AgentCounters, install_stop_handler};
use hardwarescope::fleet::config::AgentConfig;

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
                "connect_timeout_ms": 10000
            });
            let text = serde_json::to_string_pretty(&example).map_err(|error| error.to_string())?;
            std::fs::write(&output, text).map_err(|error| error.to_string())?;
            println!("wrote {}", output.display());
        }
    }
    Ok(())
}
