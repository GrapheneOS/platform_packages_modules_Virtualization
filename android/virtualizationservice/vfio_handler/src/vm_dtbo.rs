// Copyright 2026, The Android Open Source Project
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

//! Helper functions for VM DTBO operations.

use anyhow::{bail, Context};
use rustutils::android::system_properties;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::mem::size_of;
use std::path::PathBuf;
use zerocopy::{
    byteorder::{BigEndian, U32},
    FromBytes,
};

const DT_TABLE_MAGIC: u32 = 0xd7b7ab1e;

pub(crate) fn write_vm_dtbo(writer: &mut dyn Write) -> anyhow::Result<()> {
    let mut dtbo_img = open_vm_dtbo_img()?;
    let dt_table_header = get_dt_table_header(&mut dtbo_img)?;
    let vm_dtbo_idx = get_vm_dtbo_idx()?;
    let entry = get_dt_table_entry(&mut dtbo_img, &dt_table_header, vm_dtbo_idx)?;

    let dt_size = entry.dt_size.get().try_into().context("Failed to convert type")?;
    let buffer = read_values(&mut dtbo_img, dt_size, entry.dt_offset.get().into())?;

    writer.write_all(&buffer).context("Failed to write dtbo file")?;
    Ok(())
}

fn get_vm_dtbo_idx() -> anyhow::Result<u32> {
    let vm_dtbo_idx = system_properties::read("ro.boot.hypervisor.vm_dtbo_idx")
        .context("Failed to read vm_dtbo_idx")?
        .context("vm_dtbo_idx is none")?;
    let vm_dtbo_idx = vm_dtbo_idx.parse().context("vm_dtbo_idx is not an integer")?;
    Ok(vm_dtbo_idx)
}

fn open_vm_dtbo_img() -> anyhow::Result<File> {
    let slot_suffix = system_properties::read("ro.boot.slot_suffix")
        .context("Failed to read ro.boot.slot_suffix")?
        .context("slot_suffix is none")?;
    let dtbo_path = PathBuf::from(format!("/dev/block/by-name/dtbo{slot_suffix}"));
    File::open(dtbo_path).context("Failed to open DTBO partition")
}

/// The structure of DT table header in dtbo.img.
/// https://source.android.com/docs/core/architecture/dto/partitions
#[repr(C)]
#[derive(Debug, FromBytes)]
struct DtTableHeader {
    /// DT_TABLE_MAGIC
    magic: U32<BigEndian>,
    /// includes dt_table_header + all dt_table_entry and all dtb/dtbo
    _total_size: U32<BigEndian>,
    /// sizeof(dt_table_header)
    header_size: U32<BigEndian>,
    /// sizeof(dt_table_entry)
    dt_entry_size: U32<BigEndian>,
    /// number of dt_table_entry
    dt_entry_count: U32<BigEndian>,
    /// offset to the first dt_table_entry from head of dt_table_header
    dt_entries_offset: U32<BigEndian>,
    /// flash page size we assume
    _page_size: U32<BigEndian>,
    /// DTBO image version, the current version is 0. The version will be
    /// incremented when the dt_table_header struct is updated.
    _version: U32<BigEndian>,
}

/// The structure of each DT table entry (v0) in dtbo.img.
/// https://source.android.com/docs/core/architecture/dto/partitions
#[repr(C)]
#[derive(Debug, FromBytes)]
struct DtTableEntry {
    /// size of each DT
    dt_size: U32<BigEndian>,
    /// offset from head of dt_table_header
    dt_offset: U32<BigEndian>,
    /// optional, must be zero if unused
    _id: U32<BigEndian>,
    /// optional, must be zero if unused
    _rev: U32<BigEndian>,
    /// optional, must be zero if unused
    _custom: [U32<BigEndian>; 4],
}

fn read_values(file: &mut File, size: usize, offset: u64) -> anyhow::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset)).context("Cannot seek the offset")?;
    let mut buffer = vec![0_u8; size];
    file.read_exact(&mut buffer).context("Failed to read buffer")?;
    Ok(buffer)
}

fn get_dt_table_header(file: &mut File) -> anyhow::Result<DtTableHeader> {
    let values = read_values(file, size_of::<DtTableHeader>(), 0)?;
    let dt_table_header =
        DtTableHeader::read_from(values.as_slice()).context("DtTableHeader is invalid")?;
    if dt_table_header.magic.get() != DT_TABLE_MAGIC
        || dt_table_header.header_size.get() as usize != size_of::<DtTableHeader>()
    {
        bail!("DtTableHeader is invalid");
    }
    Ok(dt_table_header)
}

fn get_dt_table_entry(
    file: &mut File,
    header: &DtTableHeader,
    index: u32,
) -> anyhow::Result<DtTableEntry> {
    if index >= header.dt_entry_count.get() {
        bail!("Invalid dtbo index {index}");
    }
    let Some(prev_dt_entry_total_size) = header.dt_entry_size.get().checked_mul(index) else {
        bail!("Unexpected arithmetic result");
    };
    let Some(dt_entry_offset) =
        prev_dt_entry_total_size.checked_add(header.dt_entries_offset.get())
    else {
        bail!("Unexpected arithmetic result");
    };
    let values = read_values(file, size_of::<DtTableEntry>(), dt_entry_offset.into())?;
    let dt_table_entry = DtTableEntry::read_from(values.as_slice())
        .with_context(|| format!("DtTableEntry at index {index} is invalid."))?;
    Ok(dt_table_entry)
}
