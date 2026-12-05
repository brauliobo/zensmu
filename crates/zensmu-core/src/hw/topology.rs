use crate::error::{Error, Result};
use crate::types::CoreInfo;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Detected physical CPU topology (CCDs, CCXs, physical cores, Linux SMT siblings).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuTopology {
    pub ccd_count: u32,
    pub physical_cores: usize,
    pub logical_cpus: usize,
    pub cores: Vec<CoreInfo>,
    /// False when any CPU topology was omitted or a synthetic fallback was needed.
    #[serde(default, skip_serializing)]
    pub complete: bool,
    /// Runtime evidence for the one-L3-per-eight-slot-CCD SMU layout.
    #[serde(skip)]
    strict_smu_addresses: BTreeMap<u32, (u32, u32)>,
}

impl CpuTopology {
    /// Detect topology from `/sys/devices/system/cpu/cpu*/topology/`.
    pub fn detect_linux() -> Result<Self> {
        Self::detect_from_path(Path::new("/sys/devices/system/cpu"))
    }

    pub fn detect_from_path(cpu_root: &Path) -> Result<Self> {
        let entries = fs::read_dir(cpu_root).map_err(|e| Error::Io {
            path: cpu_root.display().to_string(),
            source: e,
        })?;

        // Map (ccd_group, physical_core_id) -> Vec<linux_cpu_id>
        // We group CCDs by L3 cache `shared_cpu_list` (each Zen CCD has its own L3),
        // falling back to `die_id`.
        let mut l3_groups: Vec<String> = Vec::new();
        let mut raw: Vec<(u32, u32, u32)> = Vec::new(); // (ccd_idx, core_id, cpu_num)

        let mut cpu_dirs: Vec<(u32, PathBuf)> = Vec::new();
        let mut complete = true;
        let mut all_have_l3 = true;
        for entry in entries {
            let Ok(entry) = entry else {
                complete = false;
                continue;
            };
            let name = entry.file_name();
            let s = name.to_string_lossy();
            if let Some(rest) = s.strip_prefix("cpu") {
                if let Ok(cpu_num) = rest.parse::<u32>() {
                    cpu_dirs.push((cpu_num, entry.path()));
                }
            }
        }
        cpu_dirs.sort_by_key(|(n, _)| *n);

        for (cpu_num, path) in &cpu_dirs {
            let topo = path.join("topology");
            let core_id_path = topo.join("core_id");
            let core_id = match read_u32(&core_id_path) {
                Some(id) => id,
                None => {
                    complete = false;
                    if !core_id_path.exists() {
                        continue;
                    }
                    *cpu_num
                }
            };

            // Determine CCD index via L3 cache shared_cpu_list when present (Zen 3/4/5 = 1 L3 per CCD)
            let l3_list = fs::read_to_string(path.join("cache/index3/shared_cpu_list"))
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());

            let ccd_idx = if let Some(l3) = l3_list {
                if let Some(pos) = l3_groups.iter().position(|g| g == &l3) {
                    pos as u32
                } else {
                    l3_groups.push(l3);
                    (l3_groups.len() - 1) as u32
                }
            } else {
                all_have_l3 = false;
                if let Some(die) = read_u32(&topo.join("die_id")) {
                    die
                } else {
                    complete = false;
                    0
                }
            };

            raw.push((ccd_idx, core_id, *cpu_num));
        }

        if raw.is_empty() {
            return Err(Error::InvalidInput(format!(
                "no CPU topology entries found under {}",
                cpu_root.display()
            )));
        }

        let logical_cpus = raw.len();
        let mut grouped: BTreeMap<(u32, u32), Vec<u32>> = BTreeMap::new();
        for (ccd, core_id, cpu_num) in raw {
            grouped.entry((ccd, core_id)).or_default().push(cpu_num);
        }

        let strict_smu_addresses = if complete && all_have_l3 {
            prove_smu_addresses(&cpu_dirs, &l3_groups, &grouped).unwrap_or_default()
        } else {
            BTreeMap::new()
        };

        let mut ccd_max = 0u32;
        let mut cores = Vec::with_capacity(grouped.len());
        let mut per_ccd_counter: BTreeMap<u32, u32> = BTreeMap::new();

        for (idx, ((ccd, _core_id), mut cpus)) in grouped.into_iter().enumerate() {
            cpus.sort_unstable();
            ccd_max = ccd_max.max(ccd);
            let counter = per_ccd_counter.entry(ccd).or_insert(0);
            let local_core = *counter;
            *counter += 1;

            cores.push(CoreInfo {
                index: idx as u32,
                ccd,
                ccx: 0,
                core_in_ccd: local_core,
                linux_cpus: cpus,
            });
        }

        Ok(Self {
            ccd_count: ccd_max + 1,
            physical_cores: cores.len(),
            logical_cpus,
            cores,
            complete,
            strict_smu_addresses,
        })
    }

    /// Construct a deterministic synthetic topology (for tests & fallbacks).
    pub fn synthetic(ccds: u32, cores_per_ccd: u32, threads_per_core: u32) -> Self {
        let mut cores = Vec::new();
        let mut idx = 0u32;
        let total_phys = (ccds * cores_per_ccd) as usize;
        for ccd in 0..ccds {
            for local in 0..cores_per_ccd {
                let mut linux_cpus = vec![idx];
                if threads_per_core > 1 {
                    linux_cpus.push(idx + total_phys as u32);
                }
                cores.push(CoreInfo {
                    index: idx,
                    ccd,
                    ccx: 0,
                    core_in_ccd: local,
                    linux_cpus,
                });
                idx += 1;
            }
        }
        Self {
            ccd_count: ccds,
            physical_cores: cores.len(),
            logical_cpus: cores.len() * threads_per_core as usize,
            cores,
            complete: true,
            strict_smu_addresses: BTreeMap::new(),
        }
    }

    pub fn fallback(physical_cores: u32) -> Self {
        Self {
            complete: false,
            ..Self::synthetic(1, physical_cores.max(1), 1)
        }
    }

    pub fn core(&self, index: u32) -> Option<&CoreInfo> {
        self.cores.iter().find(|c| c.index == index)
    }

    /// A hardware-proven `(ccd, slot)` for a physical core index in the
    /// one-L3-per-eight-slot-CCD layout. Callers must check that the SMU uses
    /// this layout before packing a mask. Synthetic or unproven topologies
    /// have no strict addresses; manual core numbering is independent.
    pub fn strict_smu_address(&self, core_index: u32) -> Option<(u32, u32)> {
        self.strict_smu_addresses.get(&core_index).copied()
    }

    #[cfg(test)]
    pub(crate) fn with_strict_smu_addresses(
        mut self,
        addresses: impl IntoIterator<Item = (u32, (u32, u32))>,
    ) -> Self {
        self.strict_smu_addresses = addresses.into_iter().collect();
        self
    }
}

const SMU_SLOTS_PER_CCD: u32 = 8;

fn prove_smu_addresses(
    cpu_dirs: &[(u32, PathBuf)],
    l3_groups: &[String],
    grouped: &BTreeMap<(u32, u32), Vec<u32>>,
) -> Option<BTreeMap<u32, (u32, u32)>> {
    let mut l3_cpus = vec![Vec::new(); l3_groups.len()];
    for (&(group, _), cpus) in grouped {
        l3_cpus[group as usize].extend(cpus.iter().copied());
    }
    for (list, cpus) in l3_groups.iter().zip(&mut l3_cpus) {
        cpus.sort_unstable();
        if !cpu_list_matches(list, cpus) {
            return None;
        }
    }

    let mut package = None;
    let mut ccd_for_group = vec![None; l3_groups.len()];
    let mut group_for_ccd = BTreeMap::new();
    let mut addresses = BTreeMap::new();
    for (index, (&(group, core_id), siblings)) in grouped.iter().enumerate() {
        // Use the package-relative hardware ID unchanged. Linux's L3 cache ID
        // is APIC-derived, unlike our first-seen manual CCD index. Require each
        // cache group to agree with exactly one raw CCD and vice versa.
        let ccd = core_id / SMU_SLOTS_PER_CCD;
        let group_ccd = &mut ccd_for_group[group as usize];
        if let Some(previous) = *group_ccd {
            if previous != ccd {
                return None;
            }
        } else {
            if group_for_ccd.insert(ccd, group).is_some() {
                return None;
            }
            *group_ccd = Some(ccd);
        }

        for cpu in siblings {
            let dir_index = cpu_dirs.binary_search_by_key(cpu, |(nr, _)| *nr).ok()?;
            let dir = &cpu_dirs[dir_index].1;
            let topology = dir.join("topology");
            let package_id = read_u32(&topology.join("physical_package_id"))?;
            if *package.get_or_insert(package_id) != package_id {
                return None;
            }
            let sibling_list = fs::read_to_string(topology.join("thread_siblings_list"))
                .or_else(|error| {
                    if error.kind() == std::io::ErrorKind::NotFound {
                        fs::read_to_string(topology.join("core_cpus_list"))
                    } else {
                        Err(error)
                    }
                })
                .ok()?;
            if !cpu_list_matches(sibling_list.trim(), siblings) {
                return None;
            }

            let l3 = dir.join("cache/index3");
            if read_u32(&l3.join("level"))? != 3
                || fs::read_to_string(l3.join("type")).ok()?.trim() != "Unified"
            {
                return None;
            }
            match fs::read_to_string(l3.join("id")) {
                Ok(id) if id.trim().parse::<u32>().ok() == Some(ccd) => {}
                Err(error)
                    if error.kind() == std::io::ErrorKind::NotFound
                        && l3_groups.len() == 1
                        && ccd == 0 => {}
                _ => return None,
            }
        }
        addresses.insert(index as u32, (ccd, core_id % SMU_SLOTS_PER_CCD));
    }
    Some(addresses)
}

fn cpu_list_matches(list: &str, cpus: &[u32]) -> bool {
    let mut cpus = cpus.iter().copied();
    for entry in list.split(',') {
        let (first, last) = entry.split_once('-').unwrap_or((entry, entry));
        let (Ok(first), Ok(last)) = (first.parse::<u32>(), last.parse::<u32>()) else {
            return false;
        };
        if first > last {
            return false;
        }
        for cpu in first..=last {
            if cpus.next() != Some(cpu) {
                return false;
            }
        }
    }
    cpus.next().is_none()
}

fn read_u32(path: &Path) -> Option<u32> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_cpu(
        root: &Path,
        cpu: u32,
        core_id: u32,
        siblings: &str,
        shared_l3: &str,
        l3_id: Option<u32>,
    ) {
        let dir = root.join(format!("cpu{cpu}"));
        let topo = dir.join("topology");
        let l3 = dir.join("cache/index3");
        fs::create_dir_all(&topo).unwrap();
        fs::create_dir_all(&l3).unwrap();
        fs::write(topo.join("physical_package_id"), "0\n").unwrap();
        fs::write(topo.join("core_id"), core_id.to_string()).unwrap();
        fs::write(topo.join("thread_siblings_list"), siblings).unwrap();
        fs::write(l3.join("shared_cpu_list"), shared_l3).unwrap();
        fs::write(l3.join("type"), "Unified\n").unwrap();
        fs::write(l3.join("level"), "3\n").unwrap();
        if let Some(id) = l3_id {
            fs::write(l3.join("id"), id.to_string()).unwrap();
        }
    }

    #[test]
    fn autotune_strict_topology_preserves_harvested_hardware_slots() {
        let root = tempfile::tempdir().unwrap();
        write_cpu(root.path(), 0, 0, "0,4", "0-4", None);
        write_cpu(root.path(), 1, 1, "1", "0-4", None);
        write_cpu(root.path(), 2, 2, "2", "0-4", None);
        write_cpu(root.path(), 3, 5, "3", "0-4", None);
        write_cpu(root.path(), 4, 0, "0,4", "0-4", None);

        let topo = CpuTopology::detect_from_path(root.path()).unwrap();
        assert_eq!(topo.core(0).unwrap().linux_cpus, vec![0, 4]);
        let harvested = topo.core(3).unwrap();
        assert_eq!(harvested.smu_mask(false, false), 3 << 20);
        assert_eq!(topo.strict_smu_address(harvested.index), Some((0, 5)));
    }

    #[test]
    fn autotune_strict_topology_uses_cache_id_instead_of_discovery_order() {
        let root = tempfile::tempdir().unwrap();
        write_cpu(root.path(), 0, 13, "0", "0,2", Some(1));
        write_cpu(root.path(), 1, 0, "1", "1", Some(0));
        write_cpu(root.path(), 2, 8, "2", "0,2", Some(1));

        let topo = CpuTopology::detect_from_path(root.path()).unwrap();
        assert_eq!(topo.core(0).unwrap().ccd, 0);
        assert_eq!(topo.core(0).unwrap().linux_cpus, vec![2]);
        assert_eq!(topo.strict_smu_address(0), Some((1, 0)));
        assert_eq!(topo.strict_smu_address(1), Some((1, 5)));
        assert_eq!(topo.strict_smu_address(2), Some((0, 0)));

        fs::write(root.path().join("cpu1/cache/index3/id"), "1\n").unwrap();
        let topo = CpuTopology::detect_from_path(root.path()).unwrap();
        assert!(topo
            .cores
            .iter()
            .all(|c| topo.strict_smu_address(c.index).is_none()));
    }

    #[test]
    fn autotune_strict_topology_rejects_unproven_ccd_and_socket_layouts() {
        // Anonymous L3 groups, two CCXs in one raw CCD, raw IDs from different
        // CCDs in one L3, a socket split, and incomplete L3 membership.
        for (other_core, first_list, second_list, first_id, second_id, other_pkg) in [
            (8, "0", "1", None, None, "0"),
            (5, "0", "1", Some(0), Some(0), "0"),
            (8, "0-1", "0-1", Some(0), Some(0), "0"),
            (8, "0", "1", Some(0), Some(1), "1"),
            (5, "0-2", "0-2", Some(0), Some(0), "0"),
        ] {
            let root = tempfile::tempdir().unwrap();
            write_cpu(root.path(), 0, 0, "0", first_list, first_id);
            write_cpu(root.path(), 1, other_core, "1", second_list, second_id);
            fs::write(root.path().join("cpu1/topology/physical_package_id"), other_pkg).unwrap();

            let topo = CpuTopology::detect_from_path(root.path()).unwrap();
            assert_eq!(topo.physical_cores, 2);
            assert!(topo
                .cores
                .iter()
                .all(|c| topo.strict_smu_address(c.index).is_none()));
        }
    }

    #[test]
    fn autotune_strict_topology_requires_distinct_hardware_cores() {
        let root = tempfile::tempdir().unwrap();
        write_cpu(root.path(), 0, 5, "0", "0-1", Some(0));
        write_cpu(root.path(), 1, 5, "1", "0-1", Some(0));

        let topo = CpuTopology::detect_from_path(root.path()).unwrap();
        assert_eq!(topo.physical_cores, 1);
        assert_eq!(topo.strict_smu_address(0), None);
        assert_eq!(CpuTopology::synthetic(1, 2, 1).strict_smu_address(0), None);
        assert_eq!(CpuTopology::fallback(2).strict_smu_address(0), None);
    }

    #[test]
    fn synthetic_dual_ccd_masks_are_correct() {
        // 12-core 9900X: 2 CCDs x 6 cores
        let topo = CpuTopology::synthetic(2, 6, 2);
        assert_eq!(topo.ccd_count, 2);
        assert_eq!(topo.physical_cores, 12);
        assert_eq!(topo.logical_cpus, 24);
        assert_eq!(topo.core(0).unwrap().smu_mask(false, false), 0x0000_0000);
        assert_eq!(topo.core(5).unwrap().smu_mask(false, false), 0x0050_0000);
        // Core 6 is CCD 1, core 0 -> (1 << 28) | (0 << 20)
        assert_eq!(topo.core(6).unwrap().smu_mask(false, false), 0x1000_0000);
        assert_eq!(topo.core(11).unwrap().smu_mask(false, false), 0x1050_0000);
    }

    #[test]
    fn synthetic_single_ccd_9700x_masks() {
        let topo = CpuTopology::synthetic(1, 8, 2);
        for i in 0..8u32 {
            assert_eq!(topo.core(i).unwrap().smu_mask(false, false), i << 20);
        }
    }

    #[test]
    fn synthetic_twelve_ccd_shimada_peak_masks() {
        // 96-core Threadripper PRO 9995WX: 12 CCDs (0..11) x 8 cores
        let topo = CpuTopology::synthetic(12, 8, 2);
        assert_eq!(topo.ccd_count, 12);
        assert_eq!(topo.physical_cores, 96);
        assert_eq!(topo.logical_cpus, 192);
        assert_eq!(topo.core(0).unwrap().smu_mask(false, false), 0x0000_0000);
        assert_eq!(topo.core(88).unwrap().smu_mask(false, false), 0xB000_0000);
        assert_eq!(topo.core(95).unwrap().smu_mask(false, false), 0xB070_0000);
    }
}
