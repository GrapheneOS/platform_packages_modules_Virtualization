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

//! Support for the pvmfw configuration data format.

#[cfg(test)]
extern crate alloc;

mod rollback;
mod trusted_keys;

use core::fmt;
use core::mem;
use core::num::NonZeroUsize;
use core::ops::Range;
use core::result;
use log::{info, warn};
pub use rollback::RollbackConfig;
pub use rollback::RollbackConfigEntry;
pub use rollback::RollbackConfigKeyId;
pub use rollback::RollbackConfigPolicy;
use static_assertions::const_assert_eq;
pub use trusted_keys::TrustedKeysConfig;
use zerocopy::FromBytes;
use zerocopy::Immutable;
use zerocopy::KnownLayout;
use zerocopy::Ref;

pub mod reserved_mem;

fn is_within<T: PartialOrd>(range: &core::ops::Range<T>, limits: &core::ops::Range<T>) -> bool {
    range.start >= limits.start && range.end <= limits.end
}

/// Configuration data header.
#[repr(C, packed)]
#[derive(Clone, Copy, Debug, FromBytes, Immutable, KnownLayout)]
struct Header {
    /// Magic number; must be `Header::MAGIC`.
    magic: u32,
    /// Version of the header format.
    version: Version,
    /// Total size of the configuration data.
    total_size: u32,
    /// Feature flags; currently reserved and must be zero.
    flags: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Reserved region can't fit configuration header.
    #[error("Reserved region is smaller than config header")]
    BufferTooSmall,
    /// Header has the wrong alignment
    #[error("Reserved region is misaligned")]
    HeaderMisaligned,
    /// Header doesn't contain the expect magic value.
    #[error("Wrong magic number")]
    InvalidMagic,
    /// Version of the header isn't supported.
    #[error("Version {0} not supported")]
    UnsupportedVersion(Version),
    /// Header describes configuration data that doesn't fit in the expected buffer.
    #[error("Total size ({0:#x}) overflows reserved region")]
    InvalidSize(usize),
    #[allow(dead_code)]
    /// Header entry is missing.
    #[error("Mandatory {0:?} entry is missing")]
    MissingEntry(Entry),
    /// Range described by entry does not fit within config data.
    #[error("Entry {0:?} out of bounds: {1:#x?} must be within range {2:#x?}")]
    EntryOutOfBounds(Entry, Range<usize>, Range<usize>),
    /// Entries are in out of order
    #[error("Entries are out of order")]
    EntryOutOfOrder,
}

pub type Result<T> = result::Result<T, Error>;

impl Header {
    const MAGIC: u32 = u32::from_ne_bytes(*b"pvmf");
    const VERSION_1_0: Version = Version { major: 1, minor: 0 };
    const VERSION_1_1: Version = Version { major: 1, minor: 1 };
    const VERSION_1_2: Version = Version { major: 1, minor: 2 };
    const VERSION_1_3: Version = Version { major: 1, minor: 3 };
    const VERSION_1_4: Version = Version { major: 1, minor: 4 };

    pub fn total_size(&self) -> usize {
        self.total_size as usize
    }

    pub fn body_lowest_bound(&self) -> Result<usize> {
        let entries_offset = mem::size_of::<Self>();

        // Ensure that the entries are properly aligned and do not require padding.
        const_assert_eq!(mem::align_of::<Header>() % mem::align_of::<HeaderEntry>(), 0);
        const_assert_eq!(mem::size_of::<Header>() % mem::align_of::<HeaderEntry>(), 0);

        let entries_size = self.entry_count()?.checked_mul(mem::size_of::<HeaderEntry>()).unwrap();

        Ok(entries_offset.checked_add(entries_size).unwrap())
    }

    pub fn entry_count(&self) -> Result<usize> {
        let last_entry = match self.version {
            Self::VERSION_1_0 => Entry::DebugPolicy,
            Self::VERSION_1_1 => Entry::VmDtbo,
            Self::VERSION_1_2 => Entry::VmBaseDtbo,
            Self::VERSION_1_3 => Entry::ReservedMem,
            Self::VERSION_1_4 => Entry::ExtraRollback,
            v @ Version { major: 1, .. } => {
                const LATEST: Version = Header::VERSION_1_4;
                warn!("Parsing unknown config data version {v} as version {LATEST}");
                return Ok(Entry::COUNT);
            }
            v => return Err(Error::UnsupportedVersion(v)),
        };

        Ok(last_entry as usize + 1)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Entry {
    DiceHandover,
    DebugPolicy,
    VmDtbo,
    VmBaseDtbo,
    ReservedMem,
    TrustedKeys,
    ExtraRollback,
    #[allow(non_camel_case_types)] // TODO: Use mem::variant_count once stable.
    _VARIANT_COUNT,
}

impl Entry {
    const COUNT: usize = Self::_VARIANT_COUNT as usize;

    const ALL_ENTRIES: [Entry; Self::COUNT] = [
        Self::DiceHandover,
        Self::DebugPolicy,
        Self::VmDtbo,
        Self::VmBaseDtbo,
        Self::ReservedMem,
        Self::TrustedKeys,
        Self::ExtraRollback,
    ];
}

#[derive(Default)]
pub struct Entries<'a> {
    pub dice_handover: Option<&'a mut [u8]>,
    pub debug_policy: Option<&'a [u8]>,
    pub vm_dtbo: Option<&'a mut [u8]>,
    pub vm_ref_dt: Option<&'a [u8]>,
    pub reserved_mem: Option<&'a mut [u8]>,
    pub trusted_keys: Option<&'a [u8]>,
    pub extra_rollback: Option<&'a [u8]>,
}

#[repr(C, packed)]
#[derive(Clone, Copy, Debug, FromBytes, Immutable, KnownLayout)]
struct HeaderEntry {
    offset: u32,
    size: u32,
}

#[repr(C, packed)]
#[derive(Clone, Copy, Debug, Eq, FromBytes, Immutable, KnownLayout, PartialEq)]
pub struct Version {
    minor: u16,
    major: u16,
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        // Copy the fields to local variables to prevent unaligned access.
        let (major, minor) = (self.major, self.minor);
        write!(f, "{major}.{minor}")
    }
}

/// Range with non-empty length.
#[derive(Debug, Copy, Clone)]
struct NonEmptyRange {
    start: usize,
    size: NonZeroUsize,
}

impl NonEmptyRange {
    pub fn new(start: usize, size: usize) -> Option<Self> {
        // Ensure end() is safe.
        start.checked_add(size).unwrap();

        Some(Self { start, size: NonZeroUsize::new(size)? })
    }

    fn end(&self) -> usize {
        self.start + self.len()
    }

    fn len(&self) -> usize {
        self.size.into()
    }

    fn as_range(&self) -> Range<usize> {
        self.start..self.end()
    }
}

#[derive(Debug)]
pub struct Config<'a> {
    body: &'a mut [u8],
    ranges: [Option<NonEmptyRange>; Entry::COUNT],
}

impl<'a> Config<'a> {
    /// Take ownership of a pvmfw configuration consisting of its header and following entries.
    pub fn new(bytes: &'a mut [u8]) -> Result<Self> {
        const HEADER_SIZE: usize = mem::size_of::<Header>();
        if bytes.len() < HEADER_SIZE {
            return Err(Error::BufferTooSmall);
        }

        let (header, rest) =
            Ref::<_, Header>::new_from_prefix(bytes).ok_or(Error::HeaderMisaligned)?;
        let header = Ref::into_ref(header);

        if header.magic != Header::MAGIC {
            return Err(Error::InvalidMagic);
        }

        let header_flags = header.flags;
        if header_flags != 0 {
            warn!("Ignoring unknown config flags: {header_flags:#x}");
        }

        info!("pvmfw config version: {}", header.version);

        // Validate that we won't get an invalid alignment in the following due to padding to u64.
        const_assert_eq!(HEADER_SIZE % mem::size_of::<u64>(), 0);

        // Ensure that Header::total_size isn't larger than anticipated by the caller and resize
        // the &[u8] to catch OOB accesses to entries/blobs.
        let total_size = header.total_size();
        let rest = if let Some(rest_size) = total_size.checked_sub(HEADER_SIZE) {
            rest.get_mut(..rest_size).ok_or(Error::InvalidSize(total_size))?
        } else {
            return Err(Error::InvalidSize(total_size));
        };

        let (header_entries, body) =
            zerocopy::Ref::<_, [HeaderEntry]>::new_slice_from_prefix(rest, header.entry_count()?)
                .ok_or(Error::BufferTooSmall)?;

        // Validate that we won't get an invalid alignment in the following due to padding to u64.
        const_assert_eq!(mem::size_of::<HeaderEntry>() % mem::size_of::<u64>(), 0);

        // Ensure entries are in the body.
        let limits = header.body_lowest_bound()?..total_size;
        let mut ranges: [Option<NonEmptyRange>; Entry::COUNT] = [None; Entry::COUNT];
        let mut last_end = 0;
        for entry in Entry::ALL_ENTRIES {
            let Some(header_entry) = header_entries.get(entry as usize) else { continue };
            let entry_offset = header_entry.offset.try_into().unwrap();
            let entry_size = header_entry.size.try_into().unwrap();
            let Some(range) = NonEmptyRange::new(entry_offset, entry_size) else { continue };
            let range = range.as_range();
            if !is_within(&range, &limits) {
                return Err(Error::EntryOutOfBounds(entry, range, limits));
            }

            if last_end > range.start {
                return Err(Error::EntryOutOfOrder);
            }
            last_end = range.end;

            ranges[entry as usize] = NonEmptyRange::new(
                entry_offset - limits.start, // is_within() validates safety of this.
                entry_size,
            );
        }

        Ok(Self { body, ranges })
    }

    /// Locate the various config entries.
    pub fn get_entries(self) -> Entries<'a> {
        // We require the blobs to be in the same order as the `Entry` enum (and this is checked
        // in `new` above)
        // So we can just work through the body range and split off the parts we are interested in.
        let mut offset = 0;
        let mut body = self.body;

        let mut entries: [Option<&mut [u8]>; Entry::COUNT] = Default::default();
        for (i, range) in self.ranges.iter().enumerate() {
            if let Some(range) = range {
                body = &mut body[range.start - offset..];
                let (chunk, rest) = body.split_at_mut(range.len());
                offset = range.end();
                body = rest;
                entries[i] = Some(chunk);
            }
        }
        let [
            dice_handover,
            debug_policy,
            vm_dtbo,
            vm_ref_dt,
            reserved_mem,
            trusted_keys,
            extra_rollback,
        ] = entries;

        // We have no reason to mutate so drop the `mut`.
        let debug_policy = debug_policy.map(|x| &*x);
        let vm_ref_dt = vm_ref_dt.map(|x| &*x);
        let trusted_keys = trusted_keys.map(|x| &*x);
        let extra_rollback = extra_rollback.map(|x| &*x);

        Entries {
            dice_handover,
            debug_policy,
            vm_dtbo,
            vm_ref_dt,
            reserved_mem,
            trusted_keys,
            extra_rollback,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate alloc;
    use alloc::vec::Vec;

    #[test]
    fn test_config_parsing() {
        // Construct a valid header for version 1.4
        let mut buffer = Vec::new();

        // Header
        buffer.extend_from_slice(b"pvmf"); // magic
        buffer.extend_from_slice(&4u16.to_ne_bytes()); // minor
        buffer.extend_from_slice(&1u16.to_ne_bytes()); // major

        let total_size = 16 + 56 + 7 * 4; // header + 7 entries + 7 * 4 bytes of data
        buffer.extend_from_slice(&(total_size as u32).to_ne_bytes()); // total_size
        buffer.extend_from_slice(&0u32.to_ne_bytes()); // flags

        // Entries
        let mut offset = 16 + 56;
        let size = 4;

        for _ in 0..7 {
            buffer.extend_from_slice(&(offset as u32).to_ne_bytes());
            buffer.extend_from_slice(&(size as u32).to_ne_bytes());
            offset += size;
        }

        // Body data
        buffer.extend_from_slice(b"DICE"); // DiceHandover
        buffer.extend_from_slice(b"DEBG"); // DebugPolicy
        buffer.extend_from_slice(b"DTBO"); // VmDtbo
        buffer.extend_from_slice(b"BDTB"); // VmBaseDtbo
        buffer.extend_from_slice(b"RESR"); // ReservedMem
        buffer.extend_from_slice(b"KEYS"); // TrustedKeys
        buffer.extend_from_slice(b"ROLL"); // ExtraRollback

        let mut config_bytes = buffer.clone();
        let config = Config::new(&mut config_bytes).unwrap();
        let entries = config.get_entries();

        assert_eq!(entries.dice_handover.unwrap(), b"DICE");
        assert_eq!(entries.debug_policy.unwrap(), b"DEBG");
        assert_eq!(entries.vm_dtbo.unwrap(), b"DTBO");
        assert_eq!(entries.vm_ref_dt.unwrap(), b"BDTB");
        assert_eq!(entries.reserved_mem.unwrap(), b"RESR");
        assert_eq!(entries.trusted_keys.unwrap(), b"KEYS");
        assert_eq!(entries.extra_rollback.unwrap(), b"ROLL");
    }
}
