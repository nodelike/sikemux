use std::fs;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use iroh_base::{RelayUrl, SecretKey};
use iroh_dns::dns::DnsResolver;
use iroh_relay::client::ClientBuilder;
use iroh_relay::tls::{default_provider, CaTlsConfig};
use tokio::sync::{Mutex, Semaphore};

struct Config {
    relay: RelayUrl,
    clients: usize,
    ramp: Duration,
    hold: Duration,
    connect_timeout: Duration,
    p99_limit_ms: f64,
    max_fail_rate: f64,
    keys_file: Option<String>,
}

fn usage() {
    eprintln!(
        "usage: sikemux-relay-bench [--relay URL] [--clients N] [--ramp-secs S] [--hold-secs S]\n\
         \x20                          [--connect-timeout-secs S] [--p99-limit-ms MS]\n\
         \x20                          [--max-fail-rate R] [--keys-file PATH]"
    );
}

fn parse_args() -> Result<Config, String> {
    let mut relay = "https://relay.sikemux.com/".to_string();
    let mut clients: usize = 200;
    let mut ramp_secs: f64 = 10.0;
    let mut hold_secs: f64 = 30.0;
    let mut connect_timeout_secs: f64 = 10.0;
    let mut p99_limit_ms: f64 = 500.0;
    let mut max_fail_rate: f64 = 0.01;
    let mut keys_file: Option<String> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let next = |args: &mut std::iter::Skip<std::env::Args>, flag: &str| {
            args.next()
                .ok_or_else(|| format!("missing value for {flag}"))
        };
        match arg.as_str() {
            "--relay" => relay = next(&mut args, "--relay")?,
            "--clients" => {
                clients = next(&mut args, "--clients")?
                    .parse()
                    .map_err(|e| format!("invalid --clients: {e}"))?;
            }
            "--ramp-secs" => {
                ramp_secs = next(&mut args, "--ramp-secs")?
                    .parse()
                    .map_err(|e| format!("invalid --ramp-secs: {e}"))?;
            }
            "--hold-secs" => {
                hold_secs = next(&mut args, "--hold-secs")?
                    .parse()
                    .map_err(|e| format!("invalid --hold-secs: {e}"))?;
            }
            "--connect-timeout-secs" => {
                connect_timeout_secs = next(&mut args, "--connect-timeout-secs")?
                    .parse()
                    .map_err(|e| format!("invalid --connect-timeout-secs: {e}"))?;
            }
            "--p99-limit-ms" => {
                p99_limit_ms = next(&mut args, "--p99-limit-ms")?
                    .parse()
                    .map_err(|e| format!("invalid --p99-limit-ms: {e}"))?;
            }
            "--max-fail-rate" => {
                max_fail_rate = next(&mut args, "--max-fail-rate")?
                    .parse()
                    .map_err(|e| format!("invalid --max-fail-rate: {e}"))?;
            }
            "--keys-file" => keys_file = Some(next(&mut args, "--keys-file")?),
            "-h" | "--help" => {
                usage();
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    let relay: RelayUrl = relay
        .parse()
        .map_err(|e| format!("invalid --relay URL: {e}"))?;
    if clients == 0 {
        return Err("--clients must be at least 1".into());
    }
    Ok(Config {
        relay,
        clients,
        ramp: Duration::from_secs_f64(ramp_secs.max(0.0)),
        hold: Duration::from_secs_f64(hold_secs.max(0.0)),
        connect_timeout: Duration::from_secs_f64(connect_timeout_secs.max(1.0)),
        p99_limit_ms,
        max_fail_rate,
        keys_file,
    })
}

fn load_keys(path: &str) -> Result<Vec<SecretKey>, String> {
    let contents = fs::read_to_string(path).map_err(|e| format!("read {path}: {e}"))?;
    let mut keys = Vec::new();
    for (idx, line) in contents.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let bytes =
            hex::decode(trimmed).map_err(|e| format!("{path}:{}: invalid hex: {e}", idx + 1))?;
        let array: [u8; 32] = bytes
            .try_into()
            .map_err(|_| format!("{path}:{}: expected 32-byte key", idx + 1))?;
        keys.push(SecretKey::from_bytes(&array));
    }
    if keys.is_empty() {
        return Err(format!("{path} contained no secret keys"));
    }
    Ok(keys)
}

fn ephemeral_key(seed: u64, index: usize) -> SecretKey {
    let mut state = seed ^ (index as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut bytes = [0u8; 32];
    let (chunks, _) = bytes.as_chunks_mut::<8>();
    for chunk in chunks {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *chunk = state.to_le_bytes();
    }
    SecretKey::from_bytes(&bytes)
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

#[tokio::main]
async fn main() -> ExitCode {
    let config = match parse_args() {
        Ok(config) => config,
        Err(err) => {
            eprintln!("error: {err}");
            usage();
            return ExitCode::from(2);
        }
    };

    let provided_keys = match config.keys_file.as_deref() {
        Some(path) => match load_keys(path) {
            Ok(keys) => Some(Arc::new(keys)),
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::from(2);
            }
        },
        None => None,
    };

    let tls_config = match CaTlsConfig::default().client_config(default_provider()) {
        Ok(config) => config,
        Err(err) => {
            eprintln!("error: failed to build TLS config: {err}");
            return ExitCode::from(2);
        }
    };
    let dns = DnsResolver::new();
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(1);

    let latencies = Arc::new(Mutex::new(Vec::<f64>::with_capacity(config.clients)));
    let failures = Arc::new(Mutex::new(Vec::<String>::new()));
    let in_flight = Arc::new(Semaphore::new(256));

    let started = Instant::now();
    let step = if config.clients > 1 && !config.ramp.is_zero() {
        config.ramp / (config.clients as u32 - 1)
    } else {
        Duration::ZERO
    };

    let mut handles = Vec::with_capacity(config.clients);
    for idx in 0..config.clients {
        let delay = step.saturating_mul(idx as u32);
        let relay = config.relay.clone();
        let tls_config = tls_config.clone();
        let dns = dns.clone();
        let latencies = latencies.clone();
        let failures = failures.clone();
        let in_flight = in_flight.clone();
        let hold = config.hold;
        let timeout = config.connect_timeout;
        let key = match &provided_keys {
            Some(keys) => keys[idx % keys.len()].clone(),
            None => ephemeral_key(seed, idx),
        };

        handles.push(tokio::spawn(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let _permit = in_flight.acquire().await;
            let dial_start = Instant::now();
            let builder = ClientBuilder::new(relay, key, dns).tls_client_config(tls_config);
            let connected = tokio::time::timeout(timeout, builder.connect()).await;
            drop(_permit);

            match connected {
                Ok(Ok(mut client)) => {
                    let elapsed_ms = dial_start.elapsed().as_secs_f64() * 1000.0;
                    latencies.lock().await.push(elapsed_ms);
                    let deadline = tokio::time::sleep(hold);
                    tokio::pin!(deadline);
                    loop {
                        tokio::select! {
                            _ = &mut deadline => break,
                            msg = client.next() => {
                                if msg.is_none() {
                                    break;
                                }
                            }
                        }
                    }
                    let _ = client.close().await;
                }
                Ok(Err(err)) => {
                    failures.lock().await.push(err.to_string());
                }
                Err(_) => {
                    failures
                        .lock()
                        .await
                        .push(format!("connect timed out after {}s", timeout.as_secs()));
                }
            }
        }));
    }

    for handle in handles {
        let _ = handle.await;
    }

    let mut samples = latencies.lock().await.clone();
    samples.sort_by(|a, b| a.total_cmp(b));
    let failed = failures.lock().await;
    let ok = samples.len();
    let fail_count = failed.len();
    let fail_rate = fail_count as f64 / config.clients as f64;
    let p50 = percentile(&samples, 0.50);
    let p95 = percentile(&samples, 0.95);
    let p99 = percentile(&samples, 0.99);
    let max = samples.last().copied().unwrap_or(0.0);

    println!(
        "relay={} clients={} connected={} failed={} ({:.2}%) elapsed={:.1}s",
        config.relay,
        config.clients,
        ok,
        fail_count,
        fail_rate * 100.0,
        started.elapsed().as_secs_f64()
    );
    println!(
        "handshake_ms: p50={p50:.1} p95={p95:.1} p99={p99:.1} max={max:.1} (limit={:.1})",
        config.p99_limit_ms
    );
    if !failed.is_empty() {
        let mut counts = std::collections::BTreeMap::<&str, usize>::new();
        for msg in failed.iter() {
            *counts.entry(msg.as_str()).or_default() += 1;
        }
        eprintln!("failure breakdown:");
        for (reason, count) in counts {
            eprintln!("  {count}x {reason}");
        }
    }

    let passed = ok > 0 && p99 < config.p99_limit_ms && fail_rate <= config.max_fail_rate;
    if passed {
        ExitCode::SUCCESS
    } else {
        eprintln!(
            "FAIL: require p99 < {:.1}ms and fail_rate <= {:.2}%",
            config.p99_limit_ms,
            config.max_fail_rate * 100.0
        );
        ExitCode::FAILURE
    }
}
