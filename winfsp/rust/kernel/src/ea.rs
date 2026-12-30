//! FILE_GET_EA_INFORMATION list selection. Named queries do not advance
//! the per-handle enumeration cursor.
use winfsp_driver::{ops::EaEntries, status::*};

const BAD_LIST: Status = Status(0x80000014);
const BAD_NAME: Status = Status(0x80000013);

#[repr(C)]
#[derive(Default)]
pub struct Enumeration {
    index: u32,
    generation: u32,
}
impl Enumeration {
    pub const fn new() -> Self {
        Self {
            index: 0,
            generation: 0,
        }
    }
    pub fn start(&self, index: Option<u32>, restart: bool, generation: u32) -> Result<u32, Status> {
        if let Some(index) = index {
            return Ok(index);
        }
        if restart || self.index == 0 {
            return Ok(1);
        }
        if self.generation != generation {
            return Err(Status(0xc0000053)); // STATUS_EA_CORRUPT_ERROR
        }
        Ok(self.index)
    }
    pub fn advance(&mut self, status: Status, next: u32, generation: u32) {
        if status.success() || status == BUFFER_OVERFLOW {
            self.index = next;
            self.generation = generation;
        }
    }
}

// Report the byte offset of the offending FILE_FULL_EA_INFORMATION, including
// alignment padding between entries. This offset is returned in IoStatus.
fn check_names(input: &[u8], valid: impl Fn(&[u8]) -> bool) -> Result<(), (Status, usize)> {
    let mut entries = EaEntries::new(input);
    let mut offset = 0;
    while let Some(entry) = entries.next_entry().map_err(|_| (BAD_LIST, offset))? {
        if !valid(entry.name) {
            return Err((BAD_NAME, offset));
        }
        offset = input.len() - entries.remaining();
    }
    Ok(())
}

fn take<'a>(list: &mut &'a [u8]) -> Result<&'a [u8], Status> {
    let data = *list;
    let h = data.first_chunk::<5>().ok_or(BAD_LIST)?;
    let next = u32::from_le_bytes([h[0], h[1], h[2], h[3]]) as usize;
    let end = 5 + h[4] as usize;
    if data.get(end) != Some(&0) {
        return Err(BAD_LIST);
    }
    *list = if next == 0 {
        &[]
    } else {
        if next & 3 != 0 || next <= end || next >= data.len() {
            return Err(BAD_LIST);
        }
        &data[next..]
    };
    Ok(&data[5..end])
}
fn select(
    list: &[u8],
    input: &[u8],
    output: &mut [u8],
    single: bool,
    preserve: bool,
    valid: impl Fn(&[u8]) -> bool,
    upper: impl Fn(u8) -> u8,
) -> Result<(Status, usize), Status> {
    let same = |a: &[u8], b: &[u8]| {
        a.len() == b.len() && a.iter().zip(b).all(|(&x, &y)| upper(x) == upper(y))
    };
    let mut rest = list;
    let mut bytes = 0usize;
    let mut previous = None;
    while !rest.is_empty() {
        let here = rest.len();
        let query = take(&mut rest)?;
        if !valid(query) {
            return Err(BAD_NAME);
        }
        let mut earlier = list;
        let mut duplicate = false;
        while earlier.len() > here {
            if same(take(&mut earlier)?, query) {
                duplicate = true;
                break;
            }
        }
        if duplicate {
            continue;
        }
        let mut entries = EaEntries::from_provider(input);
        let mut found = None;
        while let Some(entry) = entries.next_entry()? {
            if same(entry.name, query) {
                found = Some(entry);
                break;
            }
        }
        let (name, flags, value) =
            found.map_or((query, 0, &[][..]), |e| (e.name, e.flags, e.value));
        let start = bytes.next_multiple_of(4);
        let end = start + 9 + name.len() + value.len();
        if end > output.len() {
            return Ok((BUFFER_OVERFLOW, 0));
        }
        output[bytes..end].fill(0);
        if let Some(pos) = previous {
            output[pos..pos + 4].copy_from_slice(&((start - pos) as u32).to_le_bytes());
        }
        output[start + 4] = flags;
        output[start + 5] = name.len() as u8;
        output[start + 6..start + 8].copy_from_slice(&(value.len() as u16).to_le_bytes());
        for (dst, &c) in output[start + 8..].iter_mut().zip(name) {
            *dst = if preserve { c } else { upper(c) };
        }
        output[start + 9 + name.len()..end].copy_from_slice(value);
        bytes = end;
        previous = Some(start);
        if single {
            break;
        }
    }
    Ok((SUCCESS, bytes))
}
#[cfg(not(test))]
mod native {
    use super::*;
    use crate::wdk::*;
    use winfsp_driver::name::Names;
    unsafe extern "C" {
        static NlsMbOemCodePageTag: *const u8;
        static NlsOemLeadByteInfo: *const *const u16;
    }
    const TAG: u32 = u32::from_le_bytes(*b"FspE");
    fn valid_name(name: &[u8]) -> bool {
        // SAFETY: use the kernel's stable character tables at PASSIVE_LEVEL.
        unsafe {
            Names(&*(*FsRtlLegalAnsiCharacterArray).cast::<[u8; 128]>()).ea(name, |c| {
                c >= 128 && *NlsMbOemCodePageTag != 0 && *(*NlsOemLeadByteInfo).add(c as usize) != 0
            })
        }
    }
    pub fn validate(input: &mut [u8]) -> Result<(), (Status, usize)> {
        let mut offset = 0;
        let len = u32::try_from(input.len()).map_err(|_| (BAD_LIST, 0))?;
        if len == 0 {
            return Err((BAD_LIST, 0));
        }
        // SAFETY: callers supply an owned, captured, resident EA buffer.
        let status =
            unsafe { IoCheckEaBufferValidity(input.as_mut_ptr().cast(), len, &mut offset) };
        if status < 0 {
            return Err((Status(status as u32), offset as usize));
        }
        check_names(input, valid_name)
    }
    pub struct List(*mut u8, usize);
    impl Drop for List {
        fn drop(&mut self) {
            // SAFETY: uniquely owned nonpaged allocation.
            unsafe {
                ExFreePoolWithTag(self.0.cast(), TAG);
            }
        }
    }
    impl List {
        pub fn query(
            &self,
            input: &[u8],
            out: &mut [u8],
            single: bool,
            preserve: bool,
        ) -> Result<(Status, usize), Status> {
            // SAFETY: stable WDK character tables and an owned, initialized list.
            unsafe {
                let list = core::slice::from_raw_parts(self.0, self.1);
                select(list, input, out, single, preserve, valid_name, |c| {
                    RtlUpperChar(c as i8) as u8
                })
            }
        }
        /// # Safety
        /// Current packet's QueryEa parameters, while its thread is attached.
        pub unsafe fn capture(address: PVOID, length: u32, user: bool) -> Result<Self, Status> {
            if address.is_null() || !(6..=65536).contains(&length) {
                return Err(BAD_LIST);
            }
            // SAFETY: Windows ordinarily supplies a captured list. Probe a
            // user address in the requestor process and guard the entire copy.
            unsafe {
                if user && address.addr() < crate::dispatch::system_range() {
                    crate::seh::guarded::ProbeForRead(address, length.into(), 1)?;
                }
                let p = ExAllocatePool2(0x40, length.into(), TAG);
                if p.is_null() {
                    return Err(INSUFFICIENT_RESOURCES);
                }
                let list = Self(p.cast(), length as usize);
                crate::seh::copy(p, address, list.1)?;
                Ok(list)
            }
        }
    }
}
#[cfg(not(test))]
pub use native::{List, validate};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn continue_requires_the_same_ea_generation() {
        let mut cursor = Enumeration::new();
        assert_eq!(cursor.start(None, false, 9), Ok(1));
        cursor.advance(BUFFER_OVERFLOW, 2, 9);
        cursor.advance(BUFFER_TOO_SMALL, 4, 10);
        assert_eq!(cursor.start(None, false, 9), Ok(2));
        assert_eq!(cursor.start(None, false, 10), Err(Status(0xc0000053)));
        assert_eq!(cursor.start(None, true, 10), Ok(1));
        assert_eq!(cursor.start(Some(3), true, 10), Ok(3));
    }
    #[test]
    fn only_provider_replies_accept_an_aligned_final_stride() {
        let mut bytes = [12, 0, 0, 0, 0, 1, 0, 0, b'X', 0];
        assert!(EaEntries::new(&bytes).next_entry().is_err());
        let mut provider = EaEntries::from_provider(&bytes);
        assert_eq!(provider.next_entry().unwrap().unwrap().name, b"X");
        assert!(provider.next_entry().unwrap().is_none());
        bytes[0] = 24;
        assert!(EaEntries::from_provider(&bytes).next_entry().is_err());
    }
    #[test]
    fn check_entire_ea_chain_and_return_the_failing_offset() {
        let mut entries = [
            12, 0, 0, 0, 0, 1, 1, 0, b'a', 0, 42, 0, 0, 0, 0, 0, 128, 1, 0, 0, b'*', 0,
        ];
        let valid = |name: &[u8]| !name.contains(&b'*');
        assert_eq!(check_names(&entries, valid), Err((BAD_NAME, 12)));
        entries[20] = b'B';
        assert_eq!(check_names(&entries, valid), Ok(()));
        assert_eq!(check_names(&entries[..21], valid), Err((BAD_LIST, 12)));
    }
    #[test]
    fn selected_names_deduplicate_preserve_and_fill_missing() {
        let names = [
            8, 0, 0, 0, 1, b'a', 0, 0, 8, 0, 0, 0, 1, b'A', 0, 0, 0, 0, 0, 0, 1, b'b', 0,
        ];
        let input = [0, 0, 0, 0, 128, 1, 1, 0, b'A', 0, 42];
        let mut out = [255; 22];
        let run = |n: &[u8], out: &mut [u8], single| {
            select(
                n,
                &input,
                out,
                single,
                true,
                |s| !s.is_empty(),
                |c| c.to_ascii_uppercase(),
            )
        };
        assert_eq!(run(&names, &mut out, false), Ok((SUCCESS, 22)));
        assert_eq!(out[0], 12);
        assert_eq!(&out[4..11], &input[4..]);
        assert_eq!(&out[11..], &[0, 0, 0, 0, 0, 0, 1, 0, 0, b'b', 0]);
        assert_eq!(run(&names, &mut out[..21], false), Ok((BUFFER_OVERFLOW, 0)));
        assert_eq!(run(&names, &mut out[..11], true), Ok((SUCCESS, 11)));
        for i in 1..names.len() {
            assert!(run(&names[..i], &mut out, false).is_err());
        }
        assert_eq!(run(&[0; 6], &mut out, false), Err(BAD_NAME));
    }
}
