//! Lightweight host CPU/memory/disk observations for `/api/status` and the
//! fleet host's directory heartbeats.
//!
//! Best-effort — fields may be `None` off Linux or if `/proc` is unavailable.
//! Zero `unsafe`: reads `/proc/loadavg`, `/proc/meminfo`, `/proc/uptime`, and
//! `/proc/sys/kernel/hostname`; disk capacity comes from `rustix`'s statvfs.

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostCpuObservation {
    pub cores: Option<usize>,
    pub load_avg: Option<[f64; 3]>,
    /// `load1 / cores` when both are known.
    pub load_per_core: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostMemoryObservation {
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub available_bytes: u64,
    pub used_bytes: u64,
    pub used_ratio: f64,
}

/// Capacity of the volume holding the process's working directory.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDiskObservation {
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub available_bytes: u64,
    pub used_bytes: u64,
    pub used_ratio: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostResourceObservation {
    pub platform: String,
    pub os: String,
    pub arch: String,
    pub hostname: Option<String>,
    pub uptime_seconds: Option<f64>,
    pub cpu: HostCpuObservation,
    pub memory: Option<HostMemoryObservation>,
    pub disk: Option<HostDiskObservation>,
}

#[cfg(unix)]
fn read_disk() -> Option<HostDiskObservation> {
    let s = rustix::fs::statvfs(".").ok()?;
    let total = s.f_blocks.saturating_mul(s.f_frsize);
    if total == 0 {
        return None;
    }
    let available = s.f_bavail.saturating_mul(s.f_frsize);
    let used = total.saturating_sub(available);
    Some(HostDiskObservation {
        total_bytes: total,
        free_bytes: s.f_bfree.saturating_mul(s.f_frsize),
        available_bytes: available,
        used_bytes: used,
        used_ratio: used as f64 / total as f64,
    })
}

#[cfg(not(unix))]
fn read_disk() -> Option<HostDiskObservation> {
    None
}

/// Platform OS string matching `server-game/platform.ts` (`linux`, `darwin`, `windows`).
pub fn host_os() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    }
}

/// Platform arch string matching `server-game/platform.ts` (`x86_64`, `aarch64`, ...).
pub fn host_arch() -> &'static str {
    std::env::consts::ARCH
}

/// Parse `/proc/loadavg` (`"0.42 0.35 0.28 1/512 12345"`).
pub fn parse_proc_loadavg(raw: &str) -> Option<[f64; 3]> {
    let mut parts = raw.split_whitespace();
    let a: f64 = parts.next()?.parse().ok()?;
    let b: f64 = parts.next()?.parse().ok()?;
    let c: f64 = parts.next()?.parse().ok()?;
    if a.is_finite() && b.is_finite() && c.is_finite() {
        Some([a, b, c])
    } else {
        None
    }
}

/// Parse `/proc/uptime` (`"12345.67 98765.43"`).
pub fn parse_proc_uptime(raw: &str) -> Option<f64> {
    let first: f64 = raw.split_whitespace().next()?.parse().ok()?;
    first.is_finite().then_some(first)
}

/// Parse `/proc/meminfo` (`MemTotal`, `MemFree`, `MemAvailable` in kB).
pub fn parse_proc_meminfo(raw: &str) -> Option<HostMemoryObservation> {
    let mut total_kb: Option<u64> = None;
    let mut free_kb: Option<u64> = None;
    let mut avail_kb: Option<u64> = None;

    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = rest.split_whitespace().next().and_then(|s| s.parse().ok());
        } else if let Some(rest) = line.strip_prefix("MemFree:") {
            free_kb = rest.split_whitespace().next().and_then(|s| s.parse().ok());
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = rest.split_whitespace().next().and_then(|s| s.parse().ok());
        }
    }

    let total = total_kb?.saturating_mul(1024);
    let free = free_kb.unwrap_or(0).saturating_mul(1024);
    let available = avail_kb.map(|kb| kb.saturating_mul(1024)).unwrap_or(free);
    let used = total.saturating_sub(available);
    let used_ratio = if total > 0 {
        used as f64 / total as f64
    } else {
        0.0
    };

    Some(HostMemoryObservation {
        total_bytes: total,
        free_bytes: free,
        available_bytes: available,
        used_bytes: used,
        used_ratio,
    })
}

fn read_hostname() -> Option<String> {
    if let Ok(raw) = std::fs::read_to_string("/proc/sys/kernel/hostname") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    if let Ok(raw) = std::fs::read_to_string("/etc/hostname") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    std::env::var("HOSTNAME")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Collect host resource snapshot (never panics).
pub fn collect_host_resource_observation() -> HostResourceObservation {
    let os = host_os().to_owned();
    let arch = host_arch().to_owned();
    let platform = format!("{os}-{arch}");

    let cores = std::thread::available_parallelism()
        .ok()
        .map(|n| n.get())
        .filter(|&n| n > 0);

    let load_avg = std::fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|raw| parse_proc_loadavg(&raw));

    let load_per_core = match (load_avg, cores) {
        (Some(la), Some(c)) if c > 0 => Some(la[0] / c as f64),
        _ => None,
    };

    let memory = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|raw| parse_proc_meminfo(&raw));

    let uptime_seconds = std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|raw| parse_proc_uptime(&raw));

    let hostname = read_hostname();

    HostResourceObservation {
        platform,
        os,
        arch,
        hostname,
        uptime_seconds,
        cpu: HostCpuObservation {
            cores,
            load_avg,
            load_per_core,
        },
        memory,
        disk: read_disk(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_loadavg() {
        assert_eq!(
            parse_proc_loadavg("0.42 0.35 0.28 1/512 12345\n"),
            Some([0.42, 0.35, 0.28])
        );
        assert_eq!(parse_proc_loadavg("bad"), None);
    }

    #[test]
    fn parses_proc_uptime() {
        assert_eq!(parse_proc_uptime("12345.67 98765.43\n"), Some(12345.67));
        assert_eq!(parse_proc_uptime(""), None);
    }

    #[test]
    fn parses_proc_meminfo_with_and_without_available() {
        let sample = "\
MemTotal:       16384000 kB
MemFree:         2048000 kB
MemAvailable:    8192000 kB
Buffers:          100000 kB
";
        let mem = parse_proc_meminfo(sample).expect("mem");
        assert_eq!(mem.total_bytes, 16_384_000 * 1024);
        assert_eq!(mem.free_bytes, 2_048_000 * 1024);
        assert_eq!(mem.available_bytes, 8_192_000 * 1024);
        assert_eq!(mem.used_bytes, 8_192_000 * 1024);
        assert!((mem.used_ratio - 0.5).abs() < 1e-9);

        let fallback = "MemTotal: 1000 kB\nMemFree: 250 kB\n";
        let mem2 = parse_proc_meminfo(fallback).expect("fallback");
        assert_eq!(mem2.available_bytes, 250 * 1024);
        assert_eq!(mem2.used_bytes, 750 * 1024);
        assert!((mem2.used_ratio - 0.75).abs() < 1e-9);
    }

    #[test]
    fn collect_observation_populates_platform_and_cores() {
        let obs = collect_host_resource_observation();
        assert!(!obs.platform.is_empty());
        assert_eq!(obs.platform, format!("{}-{}", obs.os, obs.arch));
        assert!(obs.cpu.cores.unwrap_or(0) >= 1);
        #[cfg(target_os = "linux")]
        {
            assert!(obs.cpu.load_avg.is_some());
            assert!(obs.cpu.load_per_core.is_some());
            assert!(obs.memory.is_some());
            assert!(obs.disk.is_some());
            assert!(obs.uptime_seconds.is_some());
        }
    }
}
