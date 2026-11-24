// Copyright 2022, The Android Open Source Project
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! High-level FDT functions.

use crate::Box;
use crate::RebootReason;
use crate::bootargs::BootArgsIterator;
use crate::config::reserved_mem::{NO_MAP, ResMemEntryInfo};
use crate::device_assignment::{self, DeviceAssignmentInfo, VmDtbo};
use alloc::borrow::ToOwned;
use alloc::collections::BTreeMap;
use alloc::ffi::CString;
use alloc::format;
use alloc::vec::Vec;
use core::cmp::max;
use core::cmp::min;
use core::ffi::CStr;
use core::mem::size_of;
use core::ops::Range;
use hypervisor_backends::get_device_assigner;
use libfdt::AddressRange;
use libfdt::CellIterator;
use libfdt::Fdt;
use libfdt::FdtError;
use libfdt::FdtNode;
use libfdt::FdtNodeMut;
use libfdt::Phandle;
use log::debug;
use log::error;
use log::info;
use log::warn;
use static_assertions::const_assert;
use tinyvec::ArrayVec;
use vmbase::fdt::SwiotlbInfo;
use vmbase::fdt::pci::PciMemoryFlags;
use vmbase::fdt::pci::PciRangeType;
use vmbase::layout::crosvm::MEM_START;
use vmbase::memory::SIZE_4KB;
use vmbase::util::RangeExt as _;
use zerocopy::IntoBytes as _;

/// An enumeration of errors that can occur during the FDT validation.
#[derive(Clone, Debug, thiserror::Error)]
pub enum FdtValidationError {
    /// Invalid CPU count.
    #[error("Invalid CPU count: {0}")]
    InvalidCpuCount(usize),
    /// Invalid VCpufreq Range.
    #[error("Invalid vcpufreq region: ({0:#x}, {1:#x})")]
    InvalidVcpufreq(u64, u64),
    /// Forbidden /avf/untrusted property.
    #[error("Forbidden /avf/untrusted property '{0:?}'")]
    ForbiddenUntrustedProp(&'static CStr),
}

/// For non-standardly sized integer properties, not following <#size-cells> or <#address-cells>.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum DeviceTreeInteger {
    SingleCell(u32),
    DoubleCell(u64),
}

impl DeviceTreeInteger {
    fn read_from(node: &FdtNode, name: &CStr) -> libfdt::Result<Option<Self>> {
        if let Some(bytes) = node.getprop(name)? {
            Ok(Some(Self::from_bytes(bytes).ok_or(FdtError::BadValue)?))
        } else {
            Ok(None)
        }
    }

    fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if let Some(val) = bytes.try_into().ok().map(u32::from_be_bytes) {
            return Some(Self::SingleCell(val));
        } else if let Some(val) = bytes.try_into().ok().map(u64::from_be_bytes) {
            return Some(Self::DoubleCell(val));
        }
        None
    }

    fn write_to(&self, node: &mut FdtNodeMut, name: &CStr) -> libfdt::Result<()> {
        match self {
            Self::SingleCell(value) => node.setprop(name, &value.to_be_bytes()),
            Self::DoubleCell(value) => node.setprop(name, &value.to_be_bytes()),
        }
    }
}

impl From<DeviceTreeInteger> for usize {
    fn from(i: DeviceTreeInteger) -> Self {
        match i {
            DeviceTreeInteger::SingleCell(v) => v.try_into().unwrap(),
            DeviceTreeInteger::DoubleCell(v) => v.try_into().unwrap(),
        }
    }
}

/// Returns the pair or integers or an error if only one value is present.
fn read_two_ints(
    node: &FdtNode,
    name_a: &CStr,
    name_b: &CStr,
) -> libfdt::Result<Option<(DeviceTreeInteger, DeviceTreeInteger)>> {
    let a = DeviceTreeInteger::read_from(node, name_a)?;
    let b = DeviceTreeInteger::read_from(node, name_b)?;

    match (a, b) {
        (Some(a), Some(b)) => Ok(Some((a, b))),
        (None, None) => Ok(None),
        _ => Err(FdtError::NotFound),
    }
}

/// Extract from /config the address range containing the pre-loaded kernel.
///
/// Absence of /config is not an error. However, an error is returned if only one of the two
/// properties is present.
pub fn read_kernel_range_from(fdt: &Fdt) -> libfdt::Result<Option<Range<usize>>> {
    if let Some(ref config) = fdt.node(c"/config")? {
        if let Some((addr, size)) = read_two_ints(config, c"kernel-address", c"kernel-size")? {
            let addr = usize::from(addr);
            let size = usize::from(size);
            return Ok(Some(addr..(addr + size)));
        }
    }
    Ok(None)
}

fn read_initrd_range_props(
    fdt: &Fdt,
) -> libfdt::Result<Option<(DeviceTreeInteger, DeviceTreeInteger)>> {
    if let Some(ref chosen) = fdt.chosen()? {
        read_two_ints(chosen, c"linux,initrd-start", c"linux,initrd-end")
    } else {
        Ok(None)
    }
}

/// Extract from /chosen the address range containing the pre-loaded ramdisk.
///
/// Absence is not an error as there can be initrd-less VM. However, an error is returned if only
/// one of the two properties is present.
pub fn read_initrd_range_from(fdt: &Fdt) -> libfdt::Result<Option<Range<usize>>> {
    if let Some((start, end)) = read_initrd_range_props(fdt)? {
        Ok(Some(usize::from(start)..usize::from(end)))
    } else {
        Ok(None)
    }
}

/// Read /avf/untrusted/instance-id, if present.
pub fn read_instance_id(fdt: &Fdt) -> libfdt::Result<Option<&[u8]>> {
    read_avf_untrusted_prop(fdt, c"instance-id")
}

/// Read /avf/untrusted/defer-rollback-protection, if present.
pub fn read_defer_rollback_protection(fdt: &Fdt) -> libfdt::Result<Option<&[u8]>> {
    read_avf_untrusted_prop(fdt, c"defer-rollback-protection")
}

fn read_avf_untrusted_prop<'a>(fdt: &'a Fdt, prop: &CStr) -> libfdt::Result<Option<&'a [u8]>> {
    if let Some(node) = fdt.node(c"/avf/untrusted")? { node.getprop(prop) } else { Ok(None) }
}

fn patch_initrd_range(
    fdt: &mut Fdt,
    start: &DeviceTreeInteger,
    end: &DeviceTreeInteger,
) -> libfdt::Result<()> {
    let mut node = fdt.chosen_mut()?.ok_or(FdtError::NotFound)?;
    start.write_to(&mut node, c"linux,initrd-start")?;
    end.write_to(&mut node, c"linux,initrd-end")?;
    Ok(())
}

fn read_bootargs_from(fdt: &Fdt) -> libfdt::Result<Option<CString>> {
    if let Some(chosen) = fdt.chosen()? {
        if let Some(bootargs) = chosen.getprop_str(c"bootargs")? {
            // We need to copy the string to heap because the original fdt will be invalidated
            // by the templated DT
            let copy = CString::new(bootargs.to_bytes()).map_err(|_| FdtError::BadValue)?;
            return Ok(Some(copy));
        }
    }
    Ok(None)
}

fn patch_bootargs(fdt: &mut Fdt, bootargs: &CStr) -> libfdt::Result<()> {
    let mut node = fdt.chosen_mut()?.ok_or(FdtError::NotFound)?;
    // This function is called before the verification is done. So, we just copy the bootargs to
    // the new FDT unmodified. This will be filtered again in the modify_for_next_stage function
    // if the VM is not debuggable.
    node.setprop(c"bootargs", bootargs.to_bytes_with_nul())
}

/// Reads and validates the memory range in the DT.
///
/// Only one memory range is expected with the crosvm setup for now.
fn read_and_validate_memory_range(
    fdt: &Fdt,
    alignment: usize,
) -> Result<Range<usize>, RebootReason> {
    let mut memory = fdt.memory().map_err(|e| {
        error!("Failed to read memory range from DT: {e}");
        RebootReason::InvalidFdt
    })?;
    let range = memory.next().ok_or_else(|| {
        error!("The /memory node in the DT contains no range.");
        RebootReason::InvalidFdt
    })?;
    if memory.next().is_some() {
        warn!(
            "The /memory node in the DT contains more than one memory range, \
             while only one is expected."
        );
    }
    let base = range.start;
    if base % alignment != 0 {
        error!("Memory base address {base:#x} is not aligned to {alignment:#x}");
        return Err(RebootReason::InvalidFdt);
    }
    // For simplicity, force a hardcoded memory base, for now.
    let valid_bases = [
        MEM_START,
        #[cfg(target_arch = "aarch64")]
        vmbase::layout::crosvm::PVMFW_START,
    ];
    if !valid_bases.contains(&base) {
        error!("Memory base address {base:#x} is not one of {valid_bases:#x?}");
        return Err(RebootReason::InvalidFdt);
    }

    let size = range.len();
    if size % alignment != 0 {
        error!("Memory size {size:#x} is not aligned to {alignment:#x}");
        return Err(RebootReason::InvalidFdt);
    }

    if size == 0 {
        error!("Memory size is 0");
        return Err(RebootReason::InvalidFdt);
    }
    Ok(range)
}

fn patch_memory_range(fdt: &mut Fdt, memory_range: &Range<usize>) -> libfdt::Result<()> {
    if let Some(mut memory_node) = fdt.node_mut(c"/memory")? {
        // `read_and_validate_memory_range` ensures `start` is either `MEM_START` or `PVMFW_START`.
        let addr = u64::try_from(memory_range.start).unwrap();
        let size = u64::try_from(memory_range.len()).unwrap();
        memory_node.setprop_inplace(c"reg", [addr.to_be(), size.to_be()].as_bytes())?;
    }
    Ok(())
}

#[derive(Debug, Default)]
struct CpuInfo {
    // CRITICAL: Migrated to heap-allocated Vec<u64> to prevent fatal stack overflow.
    // Expanding MAX_OPPTABLES to 32 for modern SoCs significantly increased the size of
    // CpuInfo. When allocated as an inline stack array (ArrayVec), this caused severe stack frame
    // bloat, exceeding pvmfw's fixed stack boundary and triggering a hardware fault:
    // sync_exception_current
    // Error while updating page table: Page table entry is not valid
    // ArmException: esr=Translation fault, far=0x000000007fff3eb0, elr=0x7fc2c734
    opptable_info: Option<Vec<u64>>,
    cpu_capacity: Option<u32>,
}

impl CpuInfo {
    const MAX_OPPTABLES: usize = 32;
}

fn read_opp_info_from(opp_node: FdtNode) -> libfdt::Result<Vec<u64>> {
    let mut table = Vec::new();
    let mut opp_nodes = opp_node.subnodes()?;
    for subnode in opp_nodes.by_ref().take(CpuInfo::MAX_OPPTABLES) {
        let prop = subnode.getprop_u64(c"opp-hz")?.ok_or(FdtError::NotFound)?;
        table.push(prop);
    }

    if opp_nodes.next().is_some() {
        warn!(
            "OPP table has more than {} entries: discarding extra nodes.",
            CpuInfo::MAX_OPPTABLES
        );
    }

    Ok(table)
}

#[derive(Debug, Default)]
struct ClusterTopology {
    // TODO: Support multi-level clusters & threads.
    cores: [Option<usize>; ClusterTopology::MAX_CORES_PER_CLUSTER],
}

impl ClusterTopology {
    const MAX_CORES_PER_CLUSTER: usize = 20;
}

#[derive(Debug, Default)]
struct CpuTopology {
    // TODO: Support sockets.
    clusters: [Option<ClusterTopology>; CpuTopology::MAX_CLUSTERS],
}

impl CpuTopology {
    const MAX_CLUSTERS: usize = 3;
}

fn read_cpu_map_from(fdt: &Fdt) -> libfdt::Result<Option<BTreeMap<Phandle, (usize, usize)>>> {
    let Some(cpu_map) = fdt.node(c"/cpus/cpu-map")? else {
        return Ok(None);
    };

    let mut topology = BTreeMap::new();
    for n in 0..CpuTopology::MAX_CLUSTERS {
        let name = CString::new(format!("cluster{n}")).unwrap();
        let Some(cluster) = cpu_map.subnode(&name)? else {
            break;
        };
        for m in 0..ClusterTopology::MAX_CORES_PER_CLUSTER {
            let name = CString::new(format!("core{m}")).unwrap();
            let Some(core) = cluster.subnode(&name)? else {
                break;
            };
            let cpu = core.getprop_u32(c"cpu")?.ok_or(FdtError::NotFound)?;
            let prev = topology.insert(cpu.try_into()?, (n, m));
            if prev.is_some() {
                return Err(FdtError::BadValue);
            }
        }
    }

    Ok(Some(topology))
}

fn read_cpu_info_from(
    fdt: &Fdt,
) -> libfdt::Result<(ArrayVec<[CpuInfo; DeviceTreeInfo::MAX_CPUS]>, Option<CpuTopology>)> {
    let mut cpus = ArrayVec::new();

    let cpu_map = read_cpu_map_from(fdt)?;
    let mut topology: CpuTopology = Default::default();

    let mut cpu_nodes = fdt.compatible_nodes(c"arm,armv8")?;
    for (idx, cpu) in cpu_nodes.by_ref().take(cpus.capacity()).enumerate() {
        let cpu_capacity = cpu.getprop_u32(c"capacity-dmips-mhz")?;
        let opp_phandle = cpu.getprop_u32(c"operating-points-v2")?;
        let opptable_info = if let Some(phandle) = opp_phandle {
            let phandle = phandle.try_into()?;
            let node = fdt.node_with_phandle(phandle)?.ok_or(FdtError::NotFound)?;
            Some(read_opp_info_from(node)?)
        } else {
            None
        };
        let info = CpuInfo { opptable_info, cpu_capacity };
        cpus.push(info);

        if let Some(ref cpu_map) = cpu_map {
            let phandle = cpu.get_phandle()?.ok_or(FdtError::NotFound)?;
            let (cluster, core_idx) = cpu_map.get(&phandle).ok_or(FdtError::BadValue)?;
            let cluster = topology.clusters[*cluster].get_or_insert(Default::default());
            if cluster.cores[*core_idx].is_some() {
                return Err(FdtError::BadValue);
            }
            cluster.cores[*core_idx] = Some(idx);
        }
    }

    if cpu_nodes.next().is_some() {
        warn!("DT has more than {} CPU nodes: discarding extra nodes.", cpus.capacity());
    }

    Ok((cpus, cpu_map.map(|_| topology)))
}

fn validate_cpu_info(cpus: &[CpuInfo]) -> Result<(), FdtValidationError> {
    if cfg!(target_arch = "aarch64") && cpus.is_empty() {
        Err(FdtValidationError::InvalidCpuCount(0))
    } else {
        Ok(())
    }
}

fn read_vcpufreq_info(fdt: &Fdt) -> libfdt::Result<Option<VcpufreqInfo>> {
    let mut nodes = fdt.compatible_nodes(c"qemu,virtual-cpufreq")?;
    let Some(node) = nodes.next() else {
        return Ok(None);
    };

    if nodes.next().is_some() {
        warn!("DT has more than 1 cpufreq node: discarding extra nodes.");
    }

    let mut regs = node.reg()?.ok_or(FdtError::NotFound)?;
    let reg = regs.next().ok_or(FdtError::NotFound)?;
    let size = reg.size.ok_or(FdtError::NotFound)?;

    Ok(Some(VcpufreqInfo { addr: reg.addr, size }))
}

fn validate_vcpufreq_info(
    vcpufreq_info: &VcpufreqInfo,
    cpus: &[CpuInfo],
) -> Result<(), FdtValidationError> {
    const VCPUFREQ_BASE_ADDR: u64 = 0x1040000;
    const VCPUFREQ_SIZE_PER_CPU: u64 = 0x1000; // 4KB per CPU for V2

    let base = vcpufreq_info.addr;
    let size = vcpufreq_info.size;
    let expected_size = VCPUFREQ_SIZE_PER_CPU * cpus.len() as u64;

    if (base, size) != (VCPUFREQ_BASE_ADDR, expected_size) {
        return Err(FdtValidationError::InvalidVcpufreq(base, size));
    }

    Ok(())
}

fn patch_opptable(node: FdtNodeMut, opptable: Option<&[u64]>) -> libfdt::Result<()> {
    let oppcompat = c"operating-points-v2";
    let next = node.next_compatible(oppcompat)?.ok_or(FdtError::NoSpace)?;

    let Some(opptable) = opptable else {
        return next.nop();
    };

    let mut next_subnode = next.first_subnode()?;

    for &entry in opptable {
        let mut subnode = next_subnode.ok_or(FdtError::NoSpace)?;
        subnode.setprop_inplace(c"opp-hz", &entry.to_be_bytes())?;
        next_subnode = subnode.next_subnode()?;
    }

    while let Some(current) = next_subnode {
        next_subnode = current.delete_and_next_subnode()?;
    }

    Ok(())
}

// TODO(ptosi): Rework FdtNodeMut and replace this function.
fn get_nth_compatible<'a>(
    fdt: &'a mut Fdt,
    n: usize,
    compat: &CStr,
) -> libfdt::Result<Option<FdtNodeMut<'a>>> {
    let mut node = fdt.root_mut().next_compatible(compat)?;
    for _ in 0..n {
        node = node.ok_or(FdtError::NoSpace)?.next_compatible(compat)?;
    }
    Ok(node)
}

fn patch_cpus(
    fdt: &mut Fdt,
    cpus: &[CpuInfo],
    topology: Option<&CpuTopology>,
) -> libfdt::Result<()> {
    const COMPAT: &CStr = c"arm,armv8";
    let mut cpu_phandles = Vec::new();
    for (idx, cpu) in cpus.iter().enumerate() {
        let mut cur = get_nth_compatible(fdt, idx, COMPAT)?.ok_or(FdtError::NoSpace)?;
        let phandle = cur.as_node().get_phandle()?.unwrap();
        cpu_phandles.push(phandle);
        if let Some(cpu_capacity) = cpu.cpu_capacity {
            cur.setprop_inplace(c"capacity-dmips-mhz", &cpu_capacity.to_be_bytes())?;
        }
        patch_opptable(cur, cpu.opptable_info.as_deref())?;
    }
    let mut next = get_nth_compatible(fdt, cpus.len(), COMPAT)?;
    while let Some(current) = next {
        next = current.delete_and_next_compatible(COMPAT)?;
    }

    if let Some(topology) = topology {
        for (n, cluster) in topology.clusters.iter().enumerate() {
            let path = CString::new(format!("/cpus/cpu-map/cluster{n}")).unwrap();
            let cluster_node = fdt.node_mut(&path)?.unwrap();
            if let Some(cluster) = cluster {
                let mut iter = cluster_node.first_subnode()?;
                for core in cluster.cores {
                    let mut core_node = iter.unwrap();
                    iter = if let Some(core_idx) = core {
                        let phandle = *cpu_phandles.get(core_idx).unwrap();
                        let value = u32::from(phandle).to_be_bytes();
                        core_node.setprop_inplace(c"cpu", &value)?;
                        core_node.next_subnode()?
                    } else {
                        core_node.delete_and_next_subnode()?
                    };
                }
                assert!(iter.is_none());
            } else {
                cluster_node.nop()?;
            }
        }
    } else if let Some(cpu_map) = fdt.node_mut(c"/cpus/cpu-map")? {
        cpu_map.nop()?;
    }

    Ok(())
}

fn extract_node_props(
    fdt: &Fdt,
    path: &CStr,
    warn_if_subnode: bool,
) -> libfdt::Result<BTreeMap<CString, Vec<u8>>> {
    let mut props = BTreeMap::new();
    if let Some(node) = fdt.node(path)? {
        for property in node.properties()? {
            props.insert(property.name()?.to_owned(), property.value()?.to_vec());
        }
        if warn_if_subnode {
            if let Some(subnode) = node.subnodes()?.next() {
                warn!("Ignoring all subnodes of '{path:?}': '{:?}' found", subnode.name());
            }
        }
    }

    Ok(props)
}

fn reject_forbidden_untrusted_props(
    props: &BTreeMap<CString, Vec<u8>>,
) -> Result<(), FdtValidationError> {
    const FORBIDDEN_PROPS: &[&CStr] = &[c"compatible", c"linux,phandle", c"phandle"];

    for name in FORBIDDEN_PROPS {
        if props.contains_key(*name) {
            return Err(FdtValidationError::ForbiddenUntrustedProp(name));
        }
    }

    Ok(())
}

/// Prunes properties missing from the node or with a different value. Warns when pruning.
fn prune_props_based_on_node(
    mut props: BTreeMap<CString, Vec<u8>>,
    fdt: &Fdt,
    path: &CStr,
) -> libfdt::Result<BTreeMap<CString, Vec<u8>>> {
    if props.is_empty() {
        return Ok(props); // No pruning required.
    }

    let node = fdt.node(path)?.ok_or_else(|| {
        for name in props.keys() {
            error!("Rejecting '{path:?}' property '{name:?}': reference node missing");
        }
        FdtError::BadValue
    })?;

    let mut pruned = Vec::new();
    for (name, value) in props.iter() {
        let Some(expected_value) = node.getprop(name).inspect_err(|&e| {
            error!("Failed to read reference DT '{path:?}' property '{name:?}': {e}");
        })?
        else {
            warn!("Pruning '{path:?}' of property '{name:?}': reference property not found");
            pruned.push(name.to_owned());
            continue; // TODO(ptosi): Turn this into a hard error.
        };
        if value != expected_value {
            error!("Rejecting '{path:?}' of property '{name:?}': invalid value");
            error!("\t'{name:?}' expected value: {expected_value:x?}");
            error!("\t'{name:?}' actual value: {value:x?}");
            return Err(FdtError::BadValue);
        }
    }
    for name in pruned {
        let _ = props.remove(&name);
    }
    Ok(props)
}

#[derive(Debug)]
struct PciInfo {
    ranges: [PciAddrRange; 2],
    irq_masks: ArrayVec<[PciIrqMask; PciInfo::MAX_IRQS]>,
    irq_maps: ArrayVec<[PciIrqMap; PciInfo::MAX_IRQS]>,
    has_msi_parent: bool,
}

impl PciInfo {
    const IRQ_MASK_CELLS: usize = 4;
    const IRQ_MAP_CELLS: usize = 10;
    const MAX_IRQS: usize = 16;
}

type PciAddrRange = AddressRange<(u32, u64), u64, u64>;
type PciIrqMask = [u32; PciInfo::IRQ_MASK_CELLS];
type PciIrqMap = [u32; PciInfo::IRQ_MAP_CELLS];

/// Iterator that takes N cells as a chunk
struct CellChunkIterator<'a, const N: usize> {
    cells: CellIterator<'a>,
}

impl<'a, const N: usize> CellChunkIterator<'a, N> {
    fn new(cells: CellIterator<'a>) -> Self {
        Self { cells }
    }
}

impl<const N: usize> Iterator for CellChunkIterator<'_, N> {
    type Item = [u32; N];
    fn next(&mut self) -> Option<Self::Item> {
        let mut ret: Self::Item = [0; N];
        for i in ret.iter_mut() {
            *i = self.cells.next()?;
        }
        Some(ret)
    }
}

/// Read pci host controller ranges, irq maps, and irq map masks from DT
fn read_pci_info_from(fdt: &Fdt) -> libfdt::Result<Option<PciInfo>> {
    let Some(node) = fdt.compatible_nodes(c"pci-host-cam-generic")?.next() else {
        return Ok(None);
    };

    let mut ranges = node.ranges::<(u32, u64), u64, u64>()?.ok_or(FdtError::NotFound)?;
    let range0 = ranges.next().ok_or(FdtError::NotFound)?;
    let range1 = ranges.next().ok_or(FdtError::NotFound)?;

    let irq_masks = node.getprop_cells(c"interrupt-map-mask")?.ok_or(FdtError::NotFound)?;
    let mut chunks = CellChunkIterator::<{ PciInfo::IRQ_MASK_CELLS }>::new(irq_masks);
    let irq_masks = (&mut chunks).take(PciInfo::MAX_IRQS).collect();

    if chunks.next().is_some() {
        warn!("Input DT has more than {} PCI entries!", PciInfo::MAX_IRQS);
        return Err(FdtError::NoSpace);
    }

    let irq_maps = node.getprop_cells(c"interrupt-map")?.ok_or(FdtError::NotFound)?;
    let mut chunks = CellChunkIterator::<{ PciInfo::IRQ_MAP_CELLS }>::new(irq_maps);
    let irq_maps = (&mut chunks).take(PciInfo::MAX_IRQS).collect();

    if chunks.next().is_some() {
        warn!("Input DT has more than {} PCI entries!", PciInfo::MAX_IRQS);
        return Err(FdtError::NoSpace);
    }

    let has_msi_parent = node.getprop(c"msi-parent")?.is_some();
    if has_msi_parent {
        let node = fdt.compatible_nodes(c"arm,gic-v3-its")?.next().ok_or(FdtError::NotFound)?;
        let reg = node.first_reg()?;
        if reg.addr != 0x40000000 || reg.size != Some(0x20000) {
            warn!("Input DT has GIC ITS at unexpected range: {:x?}", reg);
            return Err(FdtError::BadValue);
        }
    }

    Ok(Some(PciInfo { ranges: [range0, range1], irq_masks, irq_maps, has_msi_parent }))
}

fn validate_pci_info(pci_info: &PciInfo, memory_range: &Range<usize>) -> Result<(), RebootReason> {
    for range in pci_info.ranges.iter() {
        validate_pci_addr_range(range, memory_range)?;
    }
    for irq_mask in pci_info.irq_masks.iter() {
        validate_pci_irq_mask(irq_mask)?;
    }
    for (idx, irq_map) in pci_info.irq_maps.iter().enumerate() {
        validate_pci_irq_map(irq_map, idx)?;
    }
    Ok(())
}

fn validate_pci_addr_range(
    range: &PciAddrRange,
    memory_range: &Range<usize>,
) -> Result<(), RebootReason> {
    let mem_flags = PciMemoryFlags(range.addr.0);
    let range_type = mem_flags.range_type();
    let bus_addr = range.addr.1;
    let cpu_addr = range.parent_addr;
    let size = range.size;

    if !(range_type == PciRangeType::Memory64 || range_type == PciRangeType::Memory32) {
        error!("Invalid range type {range_type:?} for bus address {bus_addr:#x} in PCI node");
        return Err(RebootReason::InvalidFdt);
    }
    // Enforce ID bus-to-cpu mappings, as used by crosvm.
    if bus_addr != cpu_addr {
        error!("PCI bus address: {bus_addr:#x} is different from CPU address: {cpu_addr:#x}");
        return Err(RebootReason::InvalidFdt);
    }

    let Some(bus_end) = bus_addr.checked_add(size) else {
        error!("PCI address range size {size:#x} overflows");
        return Err(RebootReason::InvalidFdt);
    };

    let memory_start = memory_range.start.try_into().unwrap();
    let memory_end = memory_range.end.try_into().unwrap();

    if max(bus_addr, memory_start) < min(bus_end, memory_end) {
        error!(
            "PCI address range {bus_addr:#x}-{bus_end:#x} overlaps with main memory range {memory_start:#x}-{memory_end:#x}"
        );
        return Err(RebootReason::InvalidFdt);
    }

    Ok(())
}

fn validate_pci_irq_mask(irq_mask: &PciIrqMask) -> Result<(), RebootReason> {
    const IRQ_MASK_ADDR_HI: u32 = 0xf800;
    const IRQ_MASK_ADDR_ME: u32 = 0x0;
    const IRQ_MASK_ADDR_LO: u32 = 0x0;
    const IRQ_MASK_ANY_IRQ: u32 = 0x7;
    const EXPECTED: PciIrqMask =
        [IRQ_MASK_ADDR_HI, IRQ_MASK_ADDR_ME, IRQ_MASK_ADDR_LO, IRQ_MASK_ANY_IRQ];
    if *irq_mask != EXPECTED {
        error!("Invalid PCI irq mask {irq_mask:#?}");
        return Err(RebootReason::InvalidFdt);
    }
    Ok(())
}

fn validate_pci_irq_map(irq_map: &PciIrqMap, idx: usize) -> Result<(), RebootReason> {
    const PCI_DEVICE_IDX: usize = 11;
    const PCI_IRQ_ADDR_ME: u32 = 0;
    const PCI_IRQ_ADDR_LO: u32 = 0;
    const PCI_IRQ_INTC: u32 = 1;
    const AARCH64_IRQ_BASE: u32 = 4; // from external/crosvm/aarch64/src/lib.rs
    const GIC_SPI: u32 = 0;
    const IRQ_TYPE_LEVEL_HIGH: u32 = 4;

    let pci_addr = (irq_map[0], irq_map[1], irq_map[2]);
    let pci_irq_number = irq_map[3];
    let _controller_phandle = irq_map[4]; // skipped.
    // address-cells is <2> for GIC, interrupt-cells is <3> for GIC
    let gic_addr = (irq_map[5], irq_map[6]);
    let gic_peripheral_interrupt_type = irq_map[7];
    let gic_irq_number = irq_map[8];
    let gic_irq_type = irq_map[9];

    let phys_hi: u32 = (0x1 << PCI_DEVICE_IDX) * (idx + 1) as u32;
    let expected_pci_addr = (phys_hi, PCI_IRQ_ADDR_ME, PCI_IRQ_ADDR_LO);

    if pci_addr != expected_pci_addr {
        error!(
            "PCI device address {:#x} {:#x} {:#x} in interrupt-map is different from expected address \
               {:#x} {:#x} {:#x}",
            pci_addr.0,
            pci_addr.1,
            pci_addr.2,
            expected_pci_addr.0,
            expected_pci_addr.1,
            expected_pci_addr.2
        );
        return Err(RebootReason::InvalidFdt);
    }

    if pci_irq_number != PCI_IRQ_INTC {
        error!(
            "PCI INT# {pci_irq_number:#x} in interrupt-map is different from expected value {PCI_IRQ_INTC:#x}"
        );
        return Err(RebootReason::InvalidFdt);
    }

    if gic_addr != (0, 0) {
        error!(
            "GIC address {:#x} {:#x} in interrupt-map is different from expected address \
               {:#x} {:#x}",
            gic_addr.0, gic_addr.1, 0, 0
        );
        return Err(RebootReason::InvalidFdt);
    }

    if gic_peripheral_interrupt_type != GIC_SPI {
        error!(
            "GIC peripheral interrupt type {gic_peripheral_interrupt_type:#x} in interrupt-map is different from expected value \
               {GIC_SPI:#x}"
        );
        return Err(RebootReason::InvalidFdt);
    }

    let irq_nr: u32 = AARCH64_IRQ_BASE + (idx as u32);
    if gic_irq_number != irq_nr {
        error!(
            "GIC irq number {gic_irq_number:#x} in interrupt-map is unexpected. Expected {irq_nr:#x}"
        );
        return Err(RebootReason::InvalidFdt);
    }

    if gic_irq_type != IRQ_TYPE_LEVEL_HIGH {
        error!(
            "IRQ type in {gic_irq_type:#x} is invalid. Must be LEVEL_HIGH {IRQ_TYPE_LEVEL_HIGH:#x}"
        );
        return Err(RebootReason::InvalidFdt);
    }
    Ok(())
}

fn patch_pci_info(fdt: &mut Fdt, pci_info: &PciInfo) -> libfdt::Result<()> {
    let mut node =
        fdt.root_mut().next_compatible(c"pci-host-cam-generic")?.ok_or(FdtError::NotFound)?;

    let irq_masks_size = pci_info.irq_masks.len() * size_of::<PciIrqMask>();
    node.trimprop(c"interrupt-map-mask", irq_masks_size)?;

    let irq_maps_size = pci_info.irq_maps.len() * size_of::<PciIrqMap>();
    node.trimprop(c"interrupt-map", irq_maps_size)?;

    node.setprop_inplace(
        c"ranges",
        [pci_info.ranges[0].to_cells(), pci_info.ranges[1].to_cells()].as_flattened(),
    )?;

    if !pci_info.has_msi_parent {
        node.nop_property(c"msi-parent")?;
    }

    Ok(())
}

#[derive(Default, Debug)]
struct SerialInfo {
    addrs: ArrayVec<[u64; Self::MAX_SERIALS]>,
}

impl SerialInfo {
    const MAX_SERIALS: usize = 4;
}

fn read_serial_info_from(fdt: &Fdt) -> libfdt::Result<SerialInfo> {
    let mut addrs = ArrayVec::new();

    let mut serial_nodes = fdt.compatible_nodes(c"ns16550a")?;
    for node in serial_nodes.by_ref().take(addrs.capacity()) {
        let reg = node.first_reg()?;
        addrs.push(reg.addr);
    }
    if serial_nodes.next().is_some() {
        warn!("DT has more than {} UART nodes: discarding extra nodes.", addrs.capacity());
    }

    Ok(SerialInfo { addrs })
}

#[derive(Default, Debug, PartialEq)]
struct WdtInfo {
    addr: u64,
    size: u64,
    irq: [u32; WdtInfo::IRQ_CELLS],
}

impl WdtInfo {
    const IRQ_CELLS: usize = 3;
    const IRQ_NR: u32 = 0xf;
    const ADDR: u64 = 0x3000;
    const SIZE: u64 = 0x1000;
    const GIC_PPI: u32 = 1;
    const IRQ_TYPE_EDGE_RISING: u32 = 1;
    const GIC_FDT_IRQ_PPI_CPU_SHIFT: u32 = 8;
    // TODO(b/350498812): Rework this for >8 vCPUs.
    const GIC_FDT_IRQ_PPI_CPU_MASK: u32 = 0xff << Self::GIC_FDT_IRQ_PPI_CPU_SHIFT;

    const fn get_expected(num_cpus: usize) -> Self {
        Self {
            addr: Self::ADDR,
            size: Self::SIZE,
            irq: [
                Self::GIC_PPI,
                Self::IRQ_NR,
                ((((1 << num_cpus) - 1) << Self::GIC_FDT_IRQ_PPI_CPU_SHIFT)
                    & Self::GIC_FDT_IRQ_PPI_CPU_MASK)
                    | Self::IRQ_TYPE_EDGE_RISING,
            ],
        }
    }
}

fn read_wdt_info_from(fdt: &Fdt) -> libfdt::Result<Option<WdtInfo>> {
    let mut node_iter = fdt.compatible_nodes(c"qemu,vcpu-stall-detector")?;
    let Some(node) = node_iter.next() else {
        // Some VMs may not have qemu,vcpu-stall-detector compatible watchdogs.
        // Do not treat it as error.
        return Ok(None);
    };
    let mut ranges = node.reg()?.ok_or(FdtError::NotFound)?;

    let reg = ranges.next().ok_or(FdtError::NotFound)?;
    let size = reg.size.ok_or(FdtError::NotFound)?;
    if ranges.next().is_some() {
        warn!("Discarding extra vmwdt <reg> entries.");
    }

    let interrupts = node.getprop_cells(c"interrupts")?.ok_or(FdtError::NotFound)?;
    let mut chunks = CellChunkIterator::<{ WdtInfo::IRQ_CELLS }>::new(interrupts);
    let irq = chunks.next().ok_or(FdtError::NotFound)?;

    if chunks.next().is_some() {
        warn!("Discarding extra vmwdt <interrupts> entries.");
    }

    Ok(Some(WdtInfo { addr: reg.addr, size, irq }))
}

fn validate_wdt_info(wdt: &WdtInfo, num_cpus: usize) -> Result<(), RebootReason> {
    if *wdt != WdtInfo::get_expected(num_cpus) {
        error!("Invalid watchdog timer: {wdt:?}");
        return Err(RebootReason::InvalidFdt);
    }

    Ok(())
}

fn patch_wdt_info(
    fdt: &mut Fdt,
    wdt_info: Option<&WdtInfo>,
    num_cpus: usize,
) -> libfdt::Result<()> {
    let Some(mut node) = fdt.root_mut().next_compatible(c"qemu,vcpu-stall-detector")? else {
        return Ok(());
    };

    if wdt_info.is_some() {
        let mut interrupts = WdtInfo::get_expected(num_cpus).irq;
        for v in interrupts.iter_mut() {
            *v = v.to_be();
        }
        node.setprop_inplace(c"interrupts", interrupts.as_bytes())
    } else {
        node.nop()
    }
}

/// Patch the DT by deleting the ns16550a compatible nodes whose address are unknown
fn patch_serial_info(fdt: &mut Fdt, serial_info: &SerialInfo) -> libfdt::Result<()> {
    let name = c"ns16550a";
    let mut next = fdt.root_mut().next_compatible(name);
    while let Some(current) = next? {
        let reg =
            current.as_node().reg()?.ok_or(FdtError::NotFound)?.next().ok_or(FdtError::NotFound)?;
        next = if !serial_info.addrs.contains(&reg.addr) {
            current.delete_and_next_compatible(name)
        } else {
            current.next_compatible(name)
        }
    }
    Ok(())
}

fn validate_swiotlb_info(
    swiotlb_info: &SwiotlbInfo,
    memory: &Range<usize>,
    alignment: usize,
) -> Result<(), RebootReason> {
    let size = swiotlb_info.size;
    let align = swiotlb_info.align;

    if size == 0 || !size.is_multiple_of(alignment) {
        error!("Invalid swiotlb size {size:#x}");
        return Err(RebootReason::InvalidFdt);
    }

    if let Some(align) = align.filter(|&a| a % alignment != 0) {
        error!("Swiotlb alignment {align:#x} not aligned to {alignment:#x}");
        return Err(RebootReason::InvalidFdt);
    }

    if let Some(addr) = swiotlb_info.addr {
        if addr.checked_add(size).is_none() {
            error!("Invalid swiotlb range: addr:{addr:#x} size:{size:#x}");
            return Err(RebootReason::InvalidFdt);
        }
        if (addr % alignment) != 0 {
            error!("Swiotlb address {addr:#x} not aligned to {alignment:#x}");
            return Err(RebootReason::InvalidFdt);
        }
    }
    if let Some(range) = swiotlb_info.fixed_range() {
        if !range.is_within(memory) {
            error!("swiotlb range {range:#x?} not part of memory range {memory:#x?}");
            return Err(RebootReason::InvalidFdt);
        }
    }

    Ok(())
}

fn patch_swiotlb_info(fdt: &mut Fdt, swiotlb_info: &SwiotlbInfo) -> libfdt::Result<()> {
    let mut node =
        fdt.root_mut().next_compatible(c"restricted-dma-pool")?.ok_or(FdtError::NotFound)?;

    if let Some(range) = swiotlb_info.fixed_range() {
        node.setprop_addrrange_inplace(
            c"reg",
            range.start.try_into().unwrap(),
            range.len().try_into().unwrap(),
        )?;
        node.nop_property(c"size")?;
        node.nop_property(c"alignment")?;
    } else {
        node.nop_property(c"reg")?;
        node.setprop_inplace(c"size", &swiotlb_info.size.to_be_bytes())?;
        node.setprop_inplace(c"alignment", &swiotlb_info.align.unwrap().to_be_bytes())?;
    }

    Ok(())
}

fn patch_gic(fdt: &mut Fdt, num_cpus: usize, has_its: bool) -> libfdt::Result<()> {
    let node = fdt.compatible_nodes(c"arm,gic-v3")?.next().ok_or(FdtError::NotFound)?;
    let mut ranges = node.reg()?.ok_or(FdtError::NotFound)?;
    let range0 = ranges.next().ok_or(FdtError::NotFound)?;
    let mut range1 = ranges.next().ok_or(FdtError::NotFound)?;

    let addr = range0.addr;
    // `read_cpu_info_from()` guarantees that we have at most MAX_CPUS.
    const_assert!(DeviceTreeInfo::gic_patched_size(DeviceTreeInfo::MAX_CPUS).is_some());
    let size = u64::try_from(DeviceTreeInfo::gic_patched_size(num_cpus).unwrap()).unwrap();

    // range1 is just below range0
    range1.addr = addr - size;
    range1.size = Some(size);

    let (addr0, size0) = range0.to_cells();
    let (addr1, size1) = range1.to_cells();
    let value = [addr0, size0.unwrap(), addr1, size1.unwrap()];

    let mut node = fdt.root_mut().next_compatible(c"arm,gic-v3")?.ok_or(FdtError::NotFound)?;
    node.setprop_inplace(c"reg", value.as_flattened())?;

    if !has_its {
        node.nop_property(c"ranges")?;
        node.next_compatible(c"arm,gic-v3-its")?.ok_or(FdtError::NotFound)?.nop()?;
    }

    Ok(())
}

fn patch_timer(fdt: &mut Fdt, num_cpus: usize) -> libfdt::Result<()> {
    const NUM_INTERRUPTS: usize = 4;
    const CELLS_PER_INTERRUPT: usize = 3;
    let node = fdt.compatible_nodes(c"arm,armv8-timer")?.next().ok_or(FdtError::NotFound)?;
    let interrupts = node.getprop_cells(c"interrupts")?.ok_or(FdtError::NotFound)?;
    let mut value: ArrayVec<[u32; NUM_INTERRUPTS * CELLS_PER_INTERRUPT]> =
        interrupts.take(NUM_INTERRUPTS * CELLS_PER_INTERRUPT).collect();

    let num_cpus: u32 = num_cpus.try_into().unwrap();
    // TODO(b/350498812): Rework this for >8 vCPUs.
    let cpu_mask: u32 = (((0x1 << num_cpus) - 1) & 0xff) << 8;

    for v in value.iter_mut().skip(2).step_by(CELLS_PER_INTERRUPT) {
        *v |= cpu_mask;
    }
    for v in value.iter_mut() {
        *v = v.to_be();
    }

    let value = value.into_inner();

    let mut node = fdt.root_mut().next_compatible(c"arm,armv8-timer")?.ok_or(FdtError::NotFound)?;
    node.setprop_inplace(c"interrupts", value.as_bytes())
}

fn populate_node<'a>(
    node: &mut FdtNodeMut<'a>,
    props: &BTreeMap<CString, Vec<u8>>,
) -> libfdt::Result<()> {
    for (name, value) in props {
        node.setprop(name, value)?;
    }

    Ok(())
}

#[derive(Debug)]
struct VcpufreqInfo {
    addr: u64,
    size: u64,
}

fn patch_vcpufreq(fdt: &mut Fdt, vcpufreq_info: Option<&VcpufreqInfo>) -> libfdt::Result<()> {
    if let Some(mut node) = fdt.node_mut(c"/cpufreq")? {
        if let Some(info) = vcpufreq_info {
            node.setprop_addrrange_inplace(c"reg", info.addr, info.size)?;
        } else {
            node.nop()?;
        }
    }
    Ok(())
}

/// Valid PSCI versions allowed for guests.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PsciVersion {
    V0_2,
    V1_0,
}

impl PsciVersion {
    const V1_0_COMPAT: &CStr = c"arm,psci-1.0";
    const V0_2_COMPAT: &CStr = c"arm,psci-0.2";

    const fn get_compatible(&self) -> &'static CStr {
        match self {
            Self::V1_0 => Self::V1_0_COMPAT,
            Self::V0_2 => Self::V0_2_COMPAT,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct PsciInfo {
    version: PsciVersion,
}

fn read_psci(fdt: &Fdt) -> libfdt::Result<Option<PsciInfo>> {
    let valid_versions = &[PsciVersion::V0_2, PsciVersion::V1_0];
    for version in valid_versions {
        let compat = version.get_compatible();
        if let Some(node) = fdt.compatible_nodes(compat)?.next() {
            let method = node.getprop_str(c"method")?.ok_or(FdtError::NotFound)?;
            if method != c"hvc" {
                return Err(FdtError::BadValue);
            }
            return Ok(Some(PsciInfo { version: *version }));
        }
    }

    Ok(None)
}

fn patch_psci(fdt: &mut Fdt, psci: &PsciInfo) -> libfdt::Result<()> {
    let mut node = fdt.node_mut(c"/psci")?.ok_or(FdtError::NotFound)?;
    let node_ref = node.as_node();
    let node_compat = node_ref.getprop_str(c"compatible")?.ok_or(FdtError::NotFound)?;
    let compat = psci.version.get_compatible();

    if compat != node_compat {
        node.setprop(c"compatible", compat.to_bytes_with_nul())?;
    }

    Ok(())
}

#[derive(Debug)]
pub struct DeviceTreeInfo {
    initrd_range: Option<(DeviceTreeInteger, DeviceTreeInteger)>,
    pub memory_range: Range<usize>,
    bootargs: Option<CString>,
    cpus: ArrayVec<[CpuInfo; DeviceTreeInfo::MAX_CPUS]>,
    cpu_topology: Option<CpuTopology>,
    pci_info: Option<PciInfo>,
    serial_info: SerialInfo,
    pub swiotlb_info: Option<SwiotlbInfo>,
    device_assignment: Option<DeviceAssignmentInfo>,
    untrusted_props: BTreeMap<CString, Vec<u8>>,
    avf_props: BTreeMap<CString, Vec<u8>>,
    android_fw_props: BTreeMap<CString, Vec<u8>>,
    vcpufreq_info: Option<VcpufreqInfo>,
    wdt_info: Option<WdtInfo>,
    psci: Option<PsciInfo>,
}

impl DeviceTreeInfo {
    const MAX_CPUS: usize = 16;

    const fn gic_patched_size(num_cpus: usize) -> Option<usize> {
        const GIC_REDIST_SIZE_PER_CPU: usize = 32 * SIZE_4KB;

        GIC_REDIST_SIZE_PER_CPU.checked_mul(num_cpus)
    }
}

pub fn sanitize_device_tree<'a>(
    fdt: &'a mut Fdt,
    vm_dtbo: Option<&mut [u8]>,
    vm_ref_dt: Option<&[u8]>,
    guest_page_size: usize,
    hyp_page_size: Option<usize>,
    secretkeeper_public_key_override: Option<&[u8]>,
) -> Result<&'a mut Fdt, RebootReason> {
    let vm_ref_dt = if let Some(buffer) = vm_ref_dt {
        Some(Fdt::from_slice(buffer).map_err(|e| {
            error!("Failed to load VM reference DT: {e}");
            RebootReason::InvalidFdt
        })?)
    } else {
        None
    };
    let vm_dtbo = if let Some(buffer) = vm_dtbo {
        Some(VmDtbo::from_mut_slice(buffer).map_err(|e| {
            error!("Failed to load VM DTBO: {e}");
            RebootReason::InvalidFdt
        })?)
    } else {
        None
    };

    let info = parse_device_tree(
        fdt,
        vm_dtbo.as_deref(),
        vm_ref_dt,
        guest_page_size,
        hyp_page_size,
        secretkeeper_public_key_override,
    )?;

    const FDT_TEMPLATE: &Fdt = if cfg!(target_arch = "aarch64") {
        pvmfw_fdt_template::FDT_TEMPLATE_AARCH64
    } else if cfg!(target_arch = "x86_64") {
        pvmfw_fdt_template::FDT_TEMPLATE_X86_64
    } else {
        panic!("Missing FDT_TEMPLATE for target_arch");
    };
    fdt.clone_from(FDT_TEMPLATE).map_err(|e| {
        error!("Failed to instantiate FDT from the template DT: {e}");
        RebootReason::InvalidFdt
    })?;

    fdt.unpack().map_err(|e| {
        error!("Failed to unpack DT for patching: {e}");
        RebootReason::InvalidFdt
    })?;

    if let Some(device_assignment_info) = &info.device_assignment {
        let vm_dtbo = vm_dtbo.unwrap();
        device_assignment_info.filter(vm_dtbo).map_err(|e| {
            error!("Failed to filter VM DTBO: {e}");
            RebootReason::InvalidFdt
        })?;
        // SAFETY: Damaged VM DTBO isn't used in this API after this unsafe block.
        // VM DTBO can't be reused in any way as Fdt nor VmDtbo outside of this API because
        // it can only be instantiated after validation.
        unsafe {
            fdt.apply_overlay(vm_dtbo.as_mut()).map_err(|e| {
                error!("Failed to apply filtered VM DTBO: {e}");
                RebootReason::InvalidFdt
            })?;
        }
    }

    patch_device_tree(fdt, &info)?;

    // TODO(b/317201360): Ensure no overlapping in <reg> among devices

    fdt.pack().map_err(|e| {
        error!("Failed to unpack DT after patching: {e}");
        RebootReason::InvalidFdt
    })?;

    Ok(fdt)
}

fn parse_device_tree(
    fdt: &Fdt,
    vm_dtbo: Option<&VmDtbo>,
    vm_ref_dt: Option<&Fdt>,
    guest_page_size: usize,
    hyp_page_size: Option<usize>,
    secretkeeper_public_key_override: Option<&[u8]>,
) -> Result<DeviceTreeInfo, RebootReason> {
    let initrd_range = read_initrd_range_props(fdt).map_err(|e| {
        error!("Failed to read initrd range from DT: {e}");
        RebootReason::InvalidFdt
    })?;

    // Ensure that MMIO_GUARD can't be used to inadvertently map some memory as MMIO.
    let memory_alignment = max(hyp_page_size, Some(guest_page_size)).unwrap();
    let memory_range = read_and_validate_memory_range(fdt, memory_alignment)?;

    let bootargs = read_bootargs_from(fdt).map_err(|e| {
        error!("Failed to read bootargs from DT: {e}");
        RebootReason::InvalidFdt
    })?;

    let (cpus, cpu_topology) = read_cpu_info_from(fdt).map_err(|e| {
        error!("Failed to read CPU info from DT: {e}");
        RebootReason::InvalidFdt
    })?;
    validate_cpu_info(&cpus).map_err(|e| {
        error!("Failed to validate CPU info from DT: {e}");
        RebootReason::InvalidFdt
    })?;

    let vcpufreq_info = read_vcpufreq_info(fdt).map_err(|e| {
        error!("Failed to read vcpufreq info from DT: {e}");
        RebootReason::InvalidFdt
    })?;
    if let Some(ref info) = vcpufreq_info {
        validate_vcpufreq_info(info, &cpus).map_err(|e| {
            error!("Failed to validate vcpufreq info from DT: {e}");
            RebootReason::InvalidFdt
        })?;
    }

    let pci_info = read_pci_info_from(fdt).map_err(|e| {
        error!("Failed to read pci info from DT: {e}");
        RebootReason::InvalidFdt
    })?;
    if let Some(pci_info) = &pci_info {
        validate_pci_info(pci_info, &memory_range)?;
    }

    let wdt_info = read_wdt_info_from(fdt).map_err(|e| {
        error!("Failed to read vCPU stall detector info from DT: {e}");
        RebootReason::InvalidFdt
    })?;
    if let Some(ref info) = wdt_info {
        validate_wdt_info(info, cpus.len())?;
    }

    let serial_info = read_serial_info_from(fdt).map_err(|e| {
        error!("Failed to read serial info from DT: {e}");
        RebootReason::InvalidFdt
    })?;

    let psci = read_psci(fdt).map_err(|e| {
        error!("Failed to read PSCI info from DT: {e}");
        RebootReason::InvalidFdt
    })?;
    // PSCI is required for aarch64 pVMs.
    if cfg!(target_arch = "aarch64") && psci.is_none() {
        error!("PSCI info missing from DT");
        return Err(RebootReason::InvalidFdt);
    }

    let swiotlb_info = SwiotlbInfo::new_from_fdt(fdt).map_err(|e| {
        error!("Failed to read swiotlb info from DT: {e}");
        RebootReason::InvalidFdt
    })?;
    if cfg!(target_arch = "aarch64") && swiotlb_info.is_none() {
        error!("Swiotlb info missing from DT");
        return Err(RebootReason::InvalidFdt);
    }
    // Ensure that MEM_SHARE won't inadvertently map beyond the shared region.
    let swiotlb_alignment = max(hyp_page_size, Some(guest_page_size)).unwrap();
    if let Some(swiotlb_info) = &swiotlb_info {
        validate_swiotlb_info(swiotlb_info, &memory_range, swiotlb_alignment)?;
    }

    let device_assignment = if let Some(vm_dtbo) = vm_dtbo {
        if let Some(hypervisor) = get_device_assigner() {
            let granule = hyp_page_size.ok_or_else(|| {
                error!("No granule found during device assignment validation");
                RebootReason::InternalError
            })?;

            DeviceAssignmentInfo::parse(fdt, vm_dtbo, hypervisor, granule).map_err(|e| {
                error!("Failed to parse device assignment from DT and VM DTBO: {e}");
                RebootReason::InvalidFdt
            })?
        } else {
            warn!("Device assignment is ignored because device assigning hypervisor is missing");
            None
        }
    } else {
        None
    };

    let untrusted_props = extract_node_props(fdt, c"/avf/untrusted", true).map_err(|e| {
        error!("Failed to read /avf/untrusted properties: {e}");
        RebootReason::InvalidFdt
    })?;
    reject_forbidden_untrusted_props(&untrusted_props).map_err(|e| {
        error!("Failed to prune /avf/untrusted properties: {e}");
        RebootReason::InvalidFdt
    })?;

    let mut avf_props = if let Some(vm_ref_dt) = vm_ref_dt {
        let mut props = extract_node_props(fdt, c"/avf", false).map_err(|e| {
            error!("Failed to read /avf properties: {e}");
            RebootReason::InvalidFdt
        })?;
        if secretkeeper_public_key_override.is_some() {
            if let Some(overridden) = props.remove(c"secretkeeper_public_key") {
                warn!("Dropped /avf/secretkeeper_public_key value {overridden:?}");
            }
        }
        prune_props_based_on_node(props, vm_ref_dt, c"/avf").map_err(|e| {
            error!("Failed to validate /avf properties: {e}");
            RebootReason::InvalidFdt
        })?
    } else {
        Default::default()
    };
    if let Some(k) = secretkeeper_public_key_override {
        avf_props.insert(c"secretkeeper_public_key".to_owned(), k.to_vec());
        warn!("Injected /avf/secretkeeper_public_key value {k:?}");
    }

    let android_fw_props = if let Some(vm_ref_dt) = vm_ref_dt {
        let props = extract_node_props(fdt, c"/firmware/android", false).map_err(|e| {
            error!("Failed to read /firmware/android properties: {e}");
            RebootReason::InvalidFdt
        })?;
        prune_props_based_on_node(props, vm_ref_dt, c"/firmware/android").map_err(|e| {
            error!("Failed to validate /firmware/android properties: {e}");
            RebootReason::InvalidFdt
        })?
    } else {
        Default::default()
    };

    Ok(DeviceTreeInfo {
        initrd_range,
        memory_range,
        bootargs,
        cpus,
        cpu_topology,
        pci_info,
        serial_info,
        swiotlb_info,
        device_assignment,
        untrusted_props,
        avf_props,
        android_fw_props,
        vcpufreq_info,
        wdt_info,
        psci,
    })
}

fn patch_device_tree(fdt: &mut Fdt, info: &DeviceTreeInfo) -> Result<(), RebootReason> {
    if let Some((start, end)) = &info.initrd_range {
        patch_initrd_range(fdt, start, end).map_err(|e| {
            error!("Failed to patch initrd range to DT: {e}");
            RebootReason::InvalidFdt
        })?;
    }
    patch_memory_range(fdt, &info.memory_range).map_err(|e| {
        error!("Failed to patch memory range to DT: {e}");
        RebootReason::InvalidFdt
    })?;
    if let Some(bootargs) = &info.bootargs {
        patch_bootargs(fdt, bootargs.as_c_str()).map_err(|e| {
            error!("Failed to patch bootargs to DT: {e}");
            RebootReason::InvalidFdt
        })?;
    }
    patch_cpus(fdt, &info.cpus, info.cpu_topology.as_ref()).map_err(|e| {
        error!("Failed to patch cpus to DT: {e}");
        RebootReason::InvalidFdt
    })?;
    patch_vcpufreq(fdt, info.vcpufreq_info.as_ref()).map_err(|e| {
        error!("Failed to patch vcpufreq info to DT: {e}");
        RebootReason::InvalidFdt
    })?;
    if let Some(pci_info) = &info.pci_info {
        patch_pci_info(fdt, pci_info).map_err(|e| {
            error!("Failed to patch pci info to DT: {e}");
            RebootReason::InvalidFdt
        })?;
    }
    patch_wdt_info(fdt, info.wdt_info.as_ref(), info.cpus.len()).map_err(|e| {
        error!("Failed to patch wdt info to DT: {e}");
        RebootReason::InvalidFdt
    })?;
    patch_serial_info(fdt, &info.serial_info).map_err(|e| {
        error!("Failed to patch serial info to DT: {e}");
        RebootReason::InvalidFdt
    })?;
    if let Some(swiotlb_info) = &info.swiotlb_info {
        patch_swiotlb_info(fdt, swiotlb_info).map_err(|e| {
            error!("Failed to patch swiotlb info to DT: {e}");
            RebootReason::InvalidFdt
        })?;
    }
    if cfg!(target_arch = "aarch64") {
        // Assume there is an ITS if the PCI node has an msi-parent.
        let has_its = info.pci_info.as_ref().is_some_and(|pci_info| pci_info.has_msi_parent);
        patch_gic(fdt, info.cpus.len(), has_its).map_err(|e| {
            error!("Failed to patch gic info to DT: {e}");
            RebootReason::InvalidFdt
        })?;
        patch_timer(fdt, info.cpus.len()).map_err(|e| {
            error!("Failed to patch timer info to DT: {e}");
            RebootReason::InvalidFdt
        })?;
    }
    if let Some(psci) = &info.psci {
        patch_psci(fdt, psci).map_err(|e| {
            error!("Failed to patch PSCI info to DT: {e}");
            RebootReason::InvalidFdt
        })?;
    }
    if let Some(device_assignment) = &info.device_assignment {
        // Note: We patch values after VM DTBO is overlaid because patch may require more space
        // then VM DTBO's underlying slice is allocated.
        device_assignment.patch(fdt).map_err(|e| {
            error!("Failed to patch device assignment info to DT: {e}");
            RebootReason::InvalidFdt
        })?;
    } else {
        device_assignment::clean(fdt).map_err(|e| {
            error!("Failed to clean pre-polulated DT nodes for device assignment: {e}");
            RebootReason::InvalidFdt
        })?;
    }

    if !info.untrusted_props.is_empty() {
        let mut node = fdt.find_or_add_node_mut(c"/avf/untrusted").map_err(|e| {
            error!("Failed to create node /avf/untrusted: {e}");
            RebootReason::InvalidFdt
        })?;
        populate_node(&mut node, &info.untrusted_props).map_err(|e| {
            error!("Failed to populate /avf/untrusted: {e}");
            RebootReason::InvalidFdt
        })?;
    }

    if !info.avf_props.is_empty() {
        let mut node = fdt.find_or_add_node_mut(c"/avf").map_err(|e| {
            error!("Failed to create node /avf: {e}");
            RebootReason::InvalidFdt
        })?;
        populate_node(&mut node, &info.avf_props).map_err(|e| {
            error!("Failed to populate /avf: {e}");
            RebootReason::InvalidFdt
        })?;
    }

    if !info.android_fw_props.is_empty() {
        let mut node = fdt.find_or_add_node_mut(c"/firmware/android").map_err(|e| {
            error!("Failed to create node /firmware/android: {e}");
            RebootReason::InvalidFdt
        })?;
        populate_node(&mut node, &info.android_fw_props).map_err(|e| {
            error!("Failed to populate /firmware/android: {e}");
            RebootReason::InvalidFdt
        })?;
    }

    Ok(())
}

/// Modifies the input DT according to the fields of the configuration.
#[allow(clippy::too_many_arguments)]
pub fn modify_for_next_stage(
    fdt: &mut Fdt,
    dice_handover: Option<&[u8]>,
    new_instance: bool,
    strict_boot: bool,
    debug_policy: Option<&[u8]>,
    debuggable: bool,
    kaslr_seed: u64,
    reserved_mem: &[ResMemEntryInfo],
) -> libfdt::Result<()> {
    if let Some(debug_policy) = debug_policy {
        let backup = Vec::from(fdt.as_slice());
        fdt.unpack()?;
        let backup_fdt = Fdt::from_slice(backup.as_slice()).unwrap();
        if apply_debug_policy(fdt, backup_fdt, debug_policy)? {
            info!("Debug policy applied.");
        } else {
            // apply_debug_policy restored fdt to backup_fdt so unpack it again.
            fdt.unpack()?;
        }
    } else {
        info!("No debug policy found.");
        fdt.unpack()?;
    }

    patch_dice_node(fdt, dice_handover)?;

    if let Some(mut chosen) = fdt.chosen_mut()? {
        empty_or_delete_prop(&mut chosen, c"avf,strict-boot", strict_boot)?;
        empty_or_delete_prop(&mut chosen, c"avf,new-instance", new_instance)?;
        chosen.setprop_inplace(c"kaslr-seed", &kaslr_seed.to_be_bytes())?;
    };
    if !debuggable {
        if let Some(bootargs) = read_bootargs_from(fdt)? {
            filter_out_dangerous_bootargs(fdt, &bootargs)?;
        }
    }

    for item in reserved_mem.iter() {
        let mem_node = fdt.node_mut(c"/reserved-memory")?.ok_or(FdtError::NotFound)?;
        let name = CString::new(format!("memory@0x{:p}", item.blob.as_ptr())).unwrap();
        let mut node = mem_node.add_subnode(&name)?;

        node.appendprop(c"compatible", &item.compat.to_bytes_with_nul())?;
        node.appendprop_addrrange(c"reg", item.blob.as_ptr() as u64, item.blob.len() as u64)?;
        if item.flags & NO_MAP == NO_MAP {
            node.setprop_empty(c"no-map")?;
        }
    }

    fdt.pack()?;

    Ok(())
}

/// Patch the "google,open-dice"-compatible reserved-memory node to point to the DICE handover.
fn patch_dice_node(fdt: &mut Fdt, handover: Option<&[u8]>) -> libfdt::Result<()> {
    // The node is assumed to be present in the template DT.
    let node = fdt.node_mut(c"/reserved-memory")?.ok_or(FdtError::NotFound)?;
    let mut node = node.next_compatible(c"google,open-dice")?.ok_or(FdtError::NotFound)?;

    if let Some(r) = handover {
        let addr = (r.as_ptr() as usize).try_into().unwrap();
        let size = r.len().try_into().unwrap();
        node.setprop_addrrange_inplace(c"reg", addr, size)
    } else {
        node.nop()
    }
}

fn empty_or_delete_prop(
    fdt_node: &mut FdtNodeMut,
    prop_name: &CStr,
    keep_prop: bool,
) -> libfdt::Result<()> {
    if keep_prop {
        fdt_node.setprop_empty(prop_name)
    } else {
        fdt_node
            .delprop(prop_name)
            .or_else(|e| if e == FdtError::NotFound { Ok(()) } else { Err(e) })
    }
}

/// Apply the debug policy overlay to the guest DT.
///
/// Returns Ok(true) on success, Ok(false) on recovered failure and Err(_) on corruption of the DT.
fn apply_debug_policy(
    fdt: &mut Fdt,
    backup_fdt: &Fdt,
    debug_policy: &[u8],
) -> libfdt::Result<bool> {
    let mut debug_policy = Vec::from(debug_policy);
    let overlay = match Fdt::from_mut_slice(debug_policy.as_mut_slice()) {
        Ok(overlay) => overlay,
        Err(e) => {
            warn!("Corrupted debug policy found: {e}. Not applying.");
            return Ok(false);
        }
    };

    // SAFETY: on failure, the corrupted DT is restored using the backup.
    if let Err(e) = unsafe { fdt.apply_overlay(overlay) } {
        warn!("Failed to apply debug policy: {e}. Recovering...");
        fdt.clone_from(backup_fdt)?;
        // A successful restoration is considered success because an invalid debug policy
        // shouldn't DOS the pvmfw
        Ok(false)
    } else {
        Ok(true)
    }
}

fn has_common_debug_policy(fdt: &Fdt, debug_feature_name: &CStr) -> libfdt::Result<bool> {
    if let Some(node) = fdt.node(c"/avf/guest/common")? {
        if let Some(value) = node.getprop_u32(debug_feature_name)? {
            return Ok(value == 1);
        }
    }
    Ok(false) // if the policy doesn't exist or not 1, don't enable the debug feature
}

fn validate_hostname(hostname: &str) -> bool {
    hostname
        .strip_prefix("=")
        .is_some_and(|s| s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'))
}

fn filter_out_dangerous_bootargs(fdt: &mut Fdt, bootargs: &CStr) -> libfdt::Result<()> {
    let has_crashkernel = has_common_debug_policy(fdt, c"ramdump")?;
    let has_console = has_common_debug_policy(fdt, c"log")?;

    let accepted: &[(&str, Box<dyn Fn(Option<&str>) -> bool>)] = &[
        ("panic", Box::new(|v| if let Some(v) = v { v == "=-1" } else { false })),
        ("crashkernel", Box::new(|_| has_crashkernel)),
        ("console", Box::new(|_| has_console)),
        ("coherent_pool", Box::new(|_| true)),
        ("hostname", Box::new(|v| if let Some(v) = v { validate_hostname(v) } else { false })),
    ];

    // parse and filter out unwanted
    let mut filtered = Vec::new();
    for arg in BootArgsIterator::new(bootargs).map_err(|e| {
        info!("Invalid bootarg: {e}");
        FdtError::BadValue
    })? {
        match accepted.iter().find(|&t| t.0 == arg.name()) {
            Some((_, pred)) if pred(arg.value()) => filtered.push(arg),
            _ => debug!("Rejected bootarg {}", arg.as_ref()),
        }
    }

    // flatten into a new C-string
    let mut new_bootargs = Vec::new();
    for (i, arg) in filtered.iter().enumerate() {
        if i != 0 {
            new_bootargs.push(b' '); // separator
        }
        new_bootargs.extend_from_slice(arg.as_ref().as_bytes());
    }
    new_bootargs.push(b'\0');

    let mut node = fdt.chosen_mut()?.ok_or(FdtError::NotFound)?;
    node.setprop(c"bootargs", new_bootargs.as_slice())
}
