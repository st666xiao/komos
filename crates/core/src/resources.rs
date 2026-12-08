use crate::config::AppConfig;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::num::NonZeroUsize;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

pub const MIN_MEMORY_TARGET_MB: u64 = 256;
pub const DEFAULT_MEMORY_TARGET_MB: u64 = 1024;
/// Linux cgroup v1 reports "unlimited" as a very large kernel page-aligned sentinel
/// (typically `9223372036854771712`, i.e., ~8 EiB). Anything >= 1 PiB is treated as unlimited.
const CGROUP_V1_UNLIMITED_THRESHOLD: u64 = 1u64 << 50;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResourceProfile {
    #[default]
    Auto,
    Low,
    Balanced,
    High,
}

impl ResourceProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Low => "low",
            Self::Balanced => "balanced",
            Self::High => "high",
        }
    }

    pub fn target_mb(self) -> Option<u64> {
        match self {
            Self::Auto => None,
            Self::Low => Some(512),
            Self::Balanced => Some(1024),
            Self::High => Some(4096),
        }
    }
}

impl fmt::Display for ResourceProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ResourceProfile {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "low" => Ok(Self::Low),
            "balanced" => Ok(Self::Balanced),
            "high" => Ok(Self::High),
            other => Err(format!(
                "expected one of auto | low | balanced | high, got '{other}'"
            )),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ResourcesConfig {
    pub profile: ResourceProfile,
    pub memory_target_mb: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryTargetSource {
    Config,
    Cgroup,
    PhysicalMemory,
    Default,
}

impl MemoryTargetSource {
    pub fn as_label(self) -> &'static str {
        match self {
            Self::Config => "配置",
            Self::Cgroup => "容器",
            Self::PhysicalMemory => "物理内存",
            Self::Default => "默认",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemMemoryProbe {
    pub cgroup_limit_mb: Option<u64>,
    pub physical_memory_mb: Option<u64>,
    pub cpu_cores: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DerivedResources {
    pub heavy_permits: usize,
    pub raw_image_permits: usize,
    pub db_cache_size_mb: usize,
    pub novel_search_concurrency: usize,
    pub novel_http_concurrency: usize,
    pub novel_js_concurrency: usize,
    pub swap_toc_cache_entries: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedResources {
    pub profile: ResourceProfile,
    pub memory_target_mb: u64,
    pub source: MemoryTargetSource,
    pub cpu_cores: usize,
    pub container_limit_mb: Option<u64>,
    pub container_limit_warning: Option<String>,
    pub heavy_permits: usize,
    pub raw_image_permits: usize,
    pub db_cache_size_mb: usize,
    pub novel_search_concurrency: usize,
    pub novel_http_concurrency: usize,
    pub novel_js_concurrency: usize,
    pub swap_toc_cache_entries: usize,
}

pub fn detect_system_memory() -> SystemMemoryProbe {
    let cpu_cores = std::thread::available_parallelism()
        .map(NonZeroUsize::get)
        .unwrap_or(4);
    detect_system_memory_from(Path::new("/proc"), Path::new("/sys/fs/cgroup"), cpu_cores)
}

pub fn detect_system_memory_from(
    proc_root: &Path,
    cgroup_root: &Path,
    cpu_cores: usize,
) -> SystemMemoryProbe {
    let cgroup_limit_mb = detect_cgroup_memory_limit_bytes(proc_root, cgroup_root)
        .map(|bytes| bytes / (1024 * 1024))
        .filter(|&mb| mb > 0);
    let physical_memory_mb = detect_physical_memory_bytes(proc_root)
        .map(|bytes| bytes / (1024 * 1024))
        .filter(|&mb| mb > 0);
    SystemMemoryProbe {
        cgroup_limit_mb,
        physical_memory_mb,
        cpu_cores: cpu_cores.max(1),
    }
}

fn sanitize_cgroup_rel(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim().trim_start_matches('/');
    let mut rel = PathBuf::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(part) => rel.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(rel)
}

fn ancestors_up_to(base: &Path, rel: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut current = rel.to_path_buf();
    loop {
        if current.as_os_str().is_empty() {
            dirs.push(base.to_path_buf());
            break;
        }
        dirs.push(base.join(&current));
        if !current.pop() {
            dirs.push(base.to_path_buf());
            break;
        }
    }
    dirs
}

fn detect_cgroup_memory_limit_bytes(proc_root: &Path, cgroup_root: &Path) -> Option<u64> {
    let cgroup_text = std::fs::read_to_string(proc_root.join("self/cgroup")).ok()?;
    let mut v2_rel: Option<PathBuf> = None;
    let mut v1_rel: Option<PathBuf> = None;

    for line in cgroup_text.lines() {
        let mut parts = line.splitn(3, ':');
        let Some(hierarchy_id) = parts.next() else {
            continue;
        };
        let Some(controllers) = parts.next() else {
            continue;
        };
        let Some(raw_path) = parts.next() else {
            continue;
        };
        if hierarchy_id == "0" && controllers.is_empty() {
            v2_rel = sanitize_cgroup_rel(raw_path);
        } else if controllers.split(',').any(|c| c.trim() == "memory") {
            v1_rel = sanitize_cgroup_rel(raw_path);
        }
    }

    // Check cgroup v2 first.
    if let Some(rel) = v2_rel.as_deref() {
        let mut min_v2: Option<u64> = None;
        for dir in ancestors_up_to(cgroup_root, rel) {
            let Ok(raw) = std::fs::read_to_string(dir.join("memory.max")) else {
                continue;
            };
            let trimmed = raw.trim();
            if trimmed == "max" {
                continue;
            }
            if let Ok(bytes) = trimmed.parse::<u64>()
                && bytes > 0
            {
                min_v2 = Some(min_v2.map_or(bytes, |m| m.min(bytes)));
            }
        }
        if min_v2.is_some() {
            return min_v2;
        }
    }

    // Fall back to cgroup v1 memory controller.
    if let Some(rel) = v1_rel.as_deref() {
        let v1_base = cgroup_root.join("memory");
        let mut min_v1: Option<u64> = None;
        for dir in ancestors_up_to(&v1_base, rel) {
            if let Ok(raw) = std::fs::read_to_string(dir.join("memory.limit_in_bytes"))
                && let Ok(bytes) = raw.trim().parse::<u64>()
                && bytes > 0
                && bytes < CGROUP_V1_UNLIMITED_THRESHOLD
            {
                min_v1 = Some(min_v1.map_or(bytes, |m| m.min(bytes)));
            }
            if let Ok(stat) = std::fs::read_to_string(dir.join("memory.stat")) {
                for line in stat.lines() {
                    if let Some(val) = line.strip_prefix("hierarchical_memory_limit ")
                        && let Ok(bytes) = val.trim().parse::<u64>()
                        && bytes > 0
                        && bytes < CGROUP_V1_UNLIMITED_THRESHOLD
                    {
                        min_v1 = Some(min_v1.map_or(bytes, |m| m.min(bytes)));
                    }
                }
            }
        }
        if min_v1.is_some() {
            return min_v1;
        }
    }

    None
}

fn detect_physical_memory_bytes(proc_root: &Path) -> Option<u64> {
    let meminfo = std::fs::read_to_string(proc_root.join("meminfo")).ok()?;
    for line in meminfo.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let kib = rest.split_whitespace().next()?.parse::<u64>().ok()?;
            return kib.checked_mul(1024);
        }
    }
    None
}

pub fn derive_resources(memory_target_mb: u64, cpu_cores: usize) -> DerivedResources {
    let mem = memory_target_mb.max(MIN_MEMORY_TARGET_MB);
    let cores = cpu_cores.max(1);

    let mem_heavy = if mem < 768 {
        1
    } else if mem < 2048 {
        2
    } else {
        ((mem / 1024) as usize).clamp(2, 8)
    };
    let cpu_heavy = (cores * 3 / 4).clamp(1, 8);
    let heavy_permits = mem_heavy.min(cpu_heavy).clamp(1, 8);

    let mem_raw = ((mem / 256) as usize).clamp(1, 16);
    let cpu_raw = (cores * 2).clamp(2, 16);
    let raw_image_permits = mem_raw.min(cpu_raw).clamp(1, 16);

    let db_cache_size_mb = ((mem / 64) as usize).clamp(4, 32);

    // Sources mostly wait for the network: 16, 32 and 64 at once measured 208, 216 and 191 MiB
    // at peak, while the same search took over 60, 55 and 40 s.
    let mem_search = if mem < 512 {
        24
    } else {
        ((mem / 16) as usize).clamp(48, 128)
    };
    let cpu_search = (cores * 16).clamp(16, 128);
    let novel_search_concurrency = mem_search.min(cpu_search).clamp(8, 128);

    let novel_http_concurrency = (novel_search_concurrency * 3 / 2).clamp(12, 192);

    // One JS permit is reserved for foreground work. Going from 4 to 8 cost about 40 MiB.
    let mem_js = if mem < 512 {
        2
    } else {
        ((mem / 128) as usize).clamp(4, 16)
    };
    let cpu_js = cores.clamp(1, 16);
    let novel_js_concurrency = mem_js.min(cpu_js).clamp(1, 16);

    let swap_toc_cache_entries = if mem < 768 {
        8
    } else if mem < 2048 {
        16
    } else if mem < 3584 {
        32
    } else {
        64
    };

    DerivedResources {
        heavy_permits,
        raw_image_permits,
        db_cache_size_mb,
        novel_search_concurrency,
        novel_http_concurrency,
        novel_js_concurrency,
        swap_toc_cache_entries,
    }
}

pub(crate) fn resolve_resources_with(
    cfg: &AppConfig,
    probe: SystemMemoryProbe,
) -> ResolvedResources {
    let cpu_cores = probe.cpu_cores.max(1);
    let (memory_target_mb, source) = if cfg.resources.memory_target_mb > 0 {
        (
            cfg.resources.memory_target_mb.max(MIN_MEMORY_TARGET_MB),
            MemoryTargetSource::Config,
        )
    } else if let Some(profile_mb) = cfg.resources.profile.target_mb() {
        (profile_mb, MemoryTargetSource::Config)
    } else if let Some(cgroup_mb) = probe.cgroup_limit_mb {
        // A limit above the machine's memory is no limit.
        let limit_mb = cgroup_mb.min(probe.physical_memory_mb.unwrap_or(u64::MAX));
        (
            (limit_mb * 3 / 4).max(MIN_MEMORY_TARGET_MB),
            MemoryTargetSource::Cgroup,
        )
    } else if let Some(phys_mb) = probe.physical_memory_mb {
        (
            (phys_mb / 4).clamp(MIN_MEMORY_TARGET_MB, DEFAULT_MEMORY_TARGET_MB),
            MemoryTargetSource::PhysicalMemory,
        )
    } else {
        (DEFAULT_MEMORY_TARGET_MB, MemoryTargetSource::Default)
    };

    let container_limit_warning = if source == MemoryTargetSource::Config
        && let Some(cgroup_mb) = probe.cgroup_limit_mb
    {
        let recommended_max = cgroup_mb * 3 / 4;
        if memory_target_mb > recommended_max {
            Some(format!(
                "configured resources memory target ({memory_target_mb} MiB) exceeds 75% of container memory limit ({recommended_max} MiB of {cgroup_mb} MiB); keeping configured value"
            ))
        } else {
            None
        }
    } else {
        None
    };

    let derived = derive_resources(memory_target_mb, cpu_cores);
    let pick = |override_val: usize, auto_val: usize| -> usize {
        if override_val == 0 {
            auto_val
        } else {
            override_val
        }
    };

    ResolvedResources {
        profile: cfg.resources.profile,
        memory_target_mb,
        source,
        cpu_cores,
        container_limit_mb: probe.cgroup_limit_mb,
        container_limit_warning,
        heavy_permits: pick(cfg.worker.heavy_permits, derived.heavy_permits),
        raw_image_permits: pick(cfg.worker.raw_image_permits, derived.raw_image_permits),
        db_cache_size_mb: pick(cfg.database.cache_size_mb, derived.db_cache_size_mb),
        novel_search_concurrency: pick(
            cfg.novel.search_concurrency,
            derived.novel_search_concurrency,
        ),
        novel_http_concurrency: pick(cfg.novel.http_concurrency, derived.novel_http_concurrency),
        novel_js_concurrency: pick(cfg.novel.js_concurrency, derived.novel_js_concurrency),
        swap_toc_cache_entries: derived.swap_toc_cache_entries,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derive_resources_table_and_monotonicity() {
        let mems = [256_u64, 512, 1024, 4096];
        let cores_list = [2_usize, 4, 16];

        let balanced = derive_resources(1024, 4);
        assert_eq!(
            balanced,
            DerivedResources {
                heavy_permits: 2,
                raw_image_permits: 4,
                db_cache_size_mb: 16,
                novel_search_concurrency: 64,
                novel_http_concurrency: 96,
                novel_js_concurrency: 4,
                swap_toc_cache_entries: 16,
            }
        );

        // 512 MiB x 4 cores must be more conservative than 1024 MiB.
        let low = derive_resources(512, 4);
        assert_eq!(
            low,
            DerivedResources {
                heavy_permits: 1,
                raw_image_permits: 2,
                db_cache_size_mb: 8,
                novel_search_concurrency: 48,
                novel_http_concurrency: 72,
                novel_js_concurrency: 4,
                swap_toc_cache_entries: 8,
            }
        );

        let high_4c = derive_resources(4096, 4);
        assert_eq!(high_4c.swap_toc_cache_entries, 64);

        // Check monotonicity across memory for each core count.
        for &cores in &cores_list {
            let mut prev: Option<DerivedResources> = None;
            for &mem in &mems {
                let cur = derive_resources(mem, cores);
                if let Some(p) = prev {
                    assert!(cur.heavy_permits >= p.heavy_permits);
                    assert!(cur.raw_image_permits >= p.raw_image_permits);
                    assert!(cur.db_cache_size_mb >= p.db_cache_size_mb);
                    assert!(cur.novel_search_concurrency >= p.novel_search_concurrency);
                    assert!(cur.novel_http_concurrency >= p.novel_http_concurrency);
                    assert!(cur.novel_js_concurrency >= p.novel_js_concurrency);
                    assert!(cur.swap_toc_cache_entries >= p.swap_toc_cache_entries);
                }
                prev = Some(cur);
            }
        }

        // Check monotonicity across core count for each memory target.
        for &mem in &mems {
            let mut prev: Option<DerivedResources> = None;
            for &cores in &cores_list {
                let cur = derive_resources(mem, cores);
                if let Some(p) = prev {
                    assert!(cur.heavy_permits >= p.heavy_permits);
                    assert!(cur.raw_image_permits >= p.raw_image_permits);
                    assert!(cur.db_cache_size_mb >= p.db_cache_size_mb);
                    assert!(cur.novel_search_concurrency >= p.novel_search_concurrency);
                    assert!(cur.novel_http_concurrency >= p.novel_http_concurrency);
                    assert!(cur.novel_js_concurrency >= p.novel_js_concurrency);
                    assert!(cur.swap_toc_cache_entries >= p.swap_toc_cache_entries);
                }
                prev = Some(cur);
            }
        }
    }

    #[test]
    fn detect_cgroup_v2_and_nested_ancestors() {
        let dir = tempfile::tempdir().unwrap();
        let proc_root = dir.path().join("proc");
        let cg_root = dir.path().join("cgroup");
        std::fs::create_dir_all(proc_root.join("self")).unwrap();
        std::fs::create_dir_all(cg_root.join("docker/abc/sub")).unwrap();

        std::fs::write(proc_root.join("self/cgroup"), "0::/docker/abc\n").unwrap();
        std::fs::write(
            cg_root.join("docker/abc/memory.max"),
            format!("{}\n", 1024_u64 * 1024 * 1024),
        )
        .unwrap();

        let probe = detect_system_memory_from(&proc_root, &cg_root, 4);
        assert_eq!(probe.cgroup_limit_mb, Some(1024));
        let cfg = AppConfig::default();
        let res = cfg.resolve_resources_with(probe);
        assert_eq!(res.memory_target_mb, 768);
        assert_eq!(res.source, MemoryTargetSource::Cgroup);

        // Nested sub-cgroup with "max" inherits parent limit.
        std::fs::write(proc_root.join("self/cgroup"), "0::/docker/abc/sub\n").unwrap();
        std::fs::write(cg_root.join("docker/abc/sub/memory.max"), "max\n").unwrap();
        std::fs::write(
            cg_root.join("docker/abc/memory.max"),
            format!("{}\n", 512_u64 * 1024 * 1024),
        )
        .unwrap();
        let probe2 = detect_system_memory_from(&proc_root, &cg_root, 4);
        assert_eq!(probe2.cgroup_limit_mb, Some(512));
        let res2 = cfg.resolve_resources_with(probe2);
        assert_eq!(res2.memory_target_mb, 384);
        assert_eq!(res2.source, MemoryTargetSource::Cgroup);
    }

    #[test]
    fn detect_cgroup_v1_and_unlimited_fallback_to_physical_and_default() {
        let dir = tempfile::tempdir().unwrap();
        let proc_root = dir.path().join("proc");
        let cg_root = dir.path().join("cgroup");
        std::fs::create_dir_all(proc_root.join("self")).unwrap();
        std::fs::create_dir_all(cg_root.join("memory/docker/xyz")).unwrap();

        // v1 concrete limit 512 MiB
        std::fs::write(proc_root.join("self/cgroup"), "8:memory:/docker/xyz\n").unwrap();
        std::fs::write(
            cg_root.join("memory/docker/xyz/memory.limit_in_bytes"),
            format!("{}\n", 512_u64 * 1024 * 1024),
        )
        .unwrap();
        let probe = detect_system_memory_from(&proc_root, &cg_root, 4);
        assert_eq!(probe.cgroup_limit_mb, Some(512));

        // v1 unlimited sentinel falls back to /proc/meminfo
        std::fs::write(
            cg_root.join("memory/docker/xyz/memory.limit_in_bytes"),
            "9223372036854771712\n",
        )
        .unwrap();
        std::fs::write(
            proc_root.join("meminfo"),
            "MemTotal:        8388608 kB\nMemFree: 1024 kB\n",
        )
        .unwrap();
        let probe_phys_8g = detect_system_memory_from(&proc_root, &cg_root, 4);
        assert_eq!(probe_phys_8g.cgroup_limit_mb, None);
        assert_eq!(probe_phys_8g.physical_memory_mb, Some(8192));
        let res_8g = AppConfig::default().resolve_resources_with(probe_phys_8g);
        assert_eq!(res_8g.memory_target_mb, 1024);
        assert_eq!(res_8g.source, MemoryTargetSource::PhysicalMemory);

        // Physical memory 2 GiB -> 25% = 512 MiB
        std::fs::write(proc_root.join("meminfo"), "MemTotal:        2097152 kB\n").unwrap();
        let probe_2g = detect_system_memory_from(&proc_root, &cg_root, 4);
        let res_2g = AppConfig::default().resolve_resources_with(probe_2g);
        assert_eq!(res_2g.memory_target_mb, 512);
        assert_eq!(res_2g.source, MemoryTargetSource::PhysicalMemory);

        // Physical memory 512 MiB -> 25% = 128 MiB -> clamped to 256 MiB floor
        std::fs::write(proc_root.join("meminfo"), "MemTotal:        524288 kB\n").unwrap();
        let probe_512m = detect_system_memory_from(&proc_root, &cg_root, 4);
        let res_512m = AppConfig::default().resolve_resources_with(probe_512m);
        assert_eq!(res_512m.memory_target_mb, 256);
        assert_eq!(res_512m.source, MemoryTargetSource::PhysicalMemory);

        // Missing /proc (macOS-like) -> Default 1024 MiB
        let missing = dir.path().join("nonexistent");
        let probe_mac = detect_system_memory_from(&missing, &missing, 4);
        assert_eq!(probe_mac.cgroup_limit_mb, None);
        assert_eq!(probe_mac.physical_memory_mb, None);
        let res_mac = AppConfig::default().resolve_resources_with(probe_mac);
        assert_eq!(res_mac.memory_target_mb, 1024);
        assert_eq!(res_mac.source, MemoryTargetSource::Default);
    }

    #[test]
    fn resolution_priority_warning_and_per_item_overrides() {
        let probe = SystemMemoryProbe {
            cgroup_limit_mb: Some(1024),
            physical_memory_mb: Some(8192),
            cpu_cores: 4,
        };

        // memory_target_mb > profile > auto, and exceeding 75% container limit warns without mutating target
        let mut cfg = AppConfig::default();
        cfg.resources.profile = ResourceProfile::Low;
        cfg.resources.memory_target_mb = 1024;
        let res = cfg.resolve_resources_with(probe);
        assert_eq!(res.memory_target_mb, 1024);
        assert_eq!(res.source, MemoryTargetSource::Config);
        assert!(res.container_limit_warning.is_some());

        // profile = high inside 1024 MiB container also warns without mutating
        let mut cfg_high = AppConfig::default();
        cfg_high.resources.profile = ResourceProfile::High;
        let res_high = cfg_high.resolve_resources_with(probe);
        assert_eq!(res_high.memory_target_mb, 4096);
        assert_eq!(res_high.source, MemoryTargetSource::Config);
        assert!(res_high.container_limit_warning.is_some());
        assert_eq!(res_high.swap_toc_cache_entries, 64);

        // profile = low inside 1024 MiB container (512 <= 768) does NOT warn
        let mut cfg_low = AppConfig::default();
        cfg_low.resources.profile = ResourceProfile::Low;
        let res_low = cfg_low.resolve_resources_with(probe);
        assert_eq!(res_low.memory_target_mb, 512);
        assert!(res_low.container_limit_warning.is_none());
        assert_eq!(res_low.heavy_permits, 1);
        assert_eq!(res_low.raw_image_permits, 2);
        assert_eq!(res_low.db_cache_size_mb, 8);
        assert_eq!(res_low.swap_toc_cache_entries, 8);

        // Explicit non-zero per-item overrides win over derived values
        cfg_low.worker.heavy_permits = 3;
        cfg_low.worker.raw_image_permits = 6;
        cfg_low.database.cache_size_mb = 24;
        cfg_low.novel.search_concurrency = 20;
        cfg_low.novel.http_concurrency = 30;
        cfg_low.novel.js_concurrency = 5;
        let res_override = cfg_low.resolve_resources_with(probe);
        assert_eq!(res_override.heavy_permits, 3);
        assert_eq!(res_override.raw_image_permits, 6);
        assert_eq!(res_override.db_cache_size_mb, 24);
        assert_eq!(res_override.novel_search_concurrency, 20);
        assert_eq!(res_override.novel_http_concurrency, 30);
        assert_eq!(res_override.novel_js_concurrency, 5);
    }
}
