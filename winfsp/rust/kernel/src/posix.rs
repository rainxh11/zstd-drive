//! Kernel POSIX interoperability exports, derived from WinFsp shared/ku/posix.c.
#![allow(non_snake_case)]
use crate::wdk::*;
use core::{ffi::c_void, ptr, slice};
const TAG: u32 = u32::from_le_bytes(*b"FspI");
const PAGED: u64 = 0x100;
const OK: i32 = 0;
const INVALID: i32 = 0xc000000du32 as i32;
const INVALID_SID: i32 = 0xc0000078u32 as i32;
const NO_MEMORY: i32 = 0xc000009au32 as i32;
const INVALID_CHARS: [u32; 4] = [0x7fffffff, 0x2020002b, 0x00000008, 0x00000008];
#[repr(align(4))]
struct AlignedSid([u8; 12]);
static UNMAPPED: AlignedSid = AlignedSid([1, 1, 0, 0, 0, 0, 0, 0, 0xfe, 0xff, 0, 0]);
fn invalid(c: u16) -> bool {
    c < 128 && (INVALID_CHARS[c as usize >> 5] & (0x80000000u32 >> (c & 31))) != 0
}
fn encode_path(path: &mut [u16]) {
    for c in path {
        if *c == 92 {
            *c = 47
        } else if (0xf000..=0xf0ff).contains(c) {
            *c &= 0xff;
        }
    }
}
fn decode_path(path: &mut [u16]) {
    for c in path {
        if *c == 47 {
            *c = 92
        } else if invalid(*c) {
            *c |= 0xf000;
        }
    }
}
fn uid_components(uid: u32) -> Option<(u8, [u32; 2], usize)> {
    if uid < 0x200 || uid == 1000 {
        Some((5, [uid, 0], 1))
    } else if uid < 1000 {
        Some((5, [32, uid], 2))
    } else if (0x60000..0x70000).contains(&uid) {
        Some((16, [uid - 0x60000, 0], 1))
    } else if (0x10000..0x11000).contains(&uid) {
        Some((((uid - 0x10000) >> 8) as u8, [(uid - 0x10000) & 255, 0], 1))
    } else if uid != 65534
        && (0x1000..0x100000).contains(&uid)
        && !(0x30000..0x40000).contains(&uid)
    {
        Some((5, [uid >> 12, uid & 4095], 2))
    } else {
        None
    }
}
fn sid_uid(authority: u8, subs: &[u32]) -> u32 {
    let Some(&rid) = subs.last() else {
        return 65534;
    };
    match (authority, subs.len(), subs.first().copied().unwrap_or(0)) {
        (5, 1, _) => rid,
        (5, 2, 32) => rid,
        (5, n, 5) if n >= 2 => 65534,
        (5, n, 21) if n >= 5 => 65534,
        (5, 2, x) => x.wrapping_mul(0x1000).wrapping_add(rid),
        (16, _, _) => 0x60000u32.wrapping_add(rid),
        (5, _, _) => 65534,
        (0, _, _) if rid == 65534 => 65534,
        (a, _, _) => 0x10000u32
            .wrapping_add(0x100u32.wrapping_mul(a as u32))
            .wrapping_add(rid),
    }
}
unsafe fn alloc(n: usize) -> *mut u8 {
    // SAFETY: The caller requests a fallible paged pool allocation.
    unsafe { ExAllocatePool2(PAGED, n as u64, TAG).cast() }
}
unsafe fn free(p: *mut c_void) {
    if !p.is_null() {
        // SAFETY: Caller passes a matching live pool allocation.
        unsafe { ExFreePoolWithTag(p, TAG) }
    }
}
unsafe fn release_generated_sid(sid: PSID) {
    if sid != core::ptr::addr_of!(UNMAPPED.0).cast_mut().cast() {
        // SAFETY: This SID was allocated by FspPosixMapUidToSid.
        unsafe { free(sid.cast()) };
    }
}

/// # Safety
/// `out` is writable kernel storage; call at PASSIVE_LEVEL.
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "system" fn FspPosixMapUidToSid(uid: u32, out: *mut PSID) -> NTSTATUS {
    if out.is_null() {
        return INVALID;
    }
    // SAFETY: caller supplies a writable out pointer.
    unsafe {
        *out = core::ptr::addr_of!(UNMAPPED.0).cast_mut().cast();
        init_domains();
        if let Some((authority, parts, n)) = uid_components(uid) {
            let p = alloc(8 + n * 4);
            if !p.is_null() {
                ptr::write_bytes(p, 0, 8 + n * 4);
                *p = 1;
                *p.add(1) = n as u8;
                *p.add(7) = authority;
                for (i, x) in parts[..n].iter().enumerate() {
                    ptr::copy_nonoverlapping(x.to_le_bytes().as_ptr(), p.add(8 + 4 * i), 4);
                }
                *out = p.cast();
            }
        } else if let Some((domain, rid)) = domain_for_uid(uid) {
            let p = alloc(28);
            if !p.is_null() {
                ptr::copy_nonoverlapping(domain, p, 24);
                *p.add(1) = 5;
                ptr::copy_nonoverlapping(rid.to_le_bytes().as_ptr(), p.add(24), 4);
                *out = p.cast();
            }
        }
        OK
    }
}
/// # Safety
/// `sid` is a readable SID and `out` is writable; call at PASSIVE_LEVEL.
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "system" fn FspPosixMapSidToUid(sid: PSID, out: *mut u32) -> NTSTATUS {
    if sid.is_null() || out.is_null() {
        return INVALID_SID;
    }
    // SAFETY: caller supplies the SID and output; Rtl validates its structure.
    unsafe {
        *out = u32::MAX;
        if RtlValidSid(sid) == 0 {
            return INVALID_SID;
        }
        let p = sid.cast::<u8>();
        let count = *p.add(1) as usize;
        if count == 0 || count > 15 {
            return INVALID_SID;
        }
        let mut subs = [0u32; 15];
        for (i, x) in subs[..count].iter_mut().enumerate() {
            *x = u32::from_le_bytes([
                *p.add(8 + i * 4),
                *p.add(9 + i * 4),
                *p.add(10 + i * 4),
                *p.add(11 + i * 4),
            ]);
        }
        init_domains();
        *out = if *p.add(7) == 5 && count >= 5 && subs[0] == 21 {
            domain_uid(p, count, subs[count - 1]).unwrap_or(65534)
        } else {
            sid_uid(*p.add(7), &subs[..count])
        };
        OK
    }
}
/// # Safety
/// `sid` was returned by the indicated creator and has not yet been released.
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "system" fn FspDeleteSid(
    sid: PSID,
    creator: Option<unsafe extern "system" fn() -> NTSTATUS>,
) {
    let matches = creator.is_some_and(|f| {
        core::ptr::fn_addr_eq(
            f,
            FspPosixMapUidToSid as unsafe extern "system" fn(u32, *mut PSID) -> NTSTATUS,
        )
    });
    if matches && sid != core::ptr::addr_of!(UNMAPPED.0).cast_mut().cast() {
        // SAFETY: The caller identifies the creator of this live allocation.
        unsafe { free(sid.cast()) }
    }
}
/// # Safety
/// `path` addresses `size` writable UTF-16 code units.
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "system" fn FspPosixEncodeWindowsPath(path: *mut u16, size: u32) {
    if !path.is_null() {
        // SAFETY: The caller provides size writable UTF-16 code units.
        unsafe { encode_path(slice::from_raw_parts_mut(path, size as usize)) }
    }
}
/// # Safety
/// `path` addresses `size` writable UTF-16 code units.
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "system" fn FspPosixDecodeWindowsPath(path: *mut u16, size: u32) {
    if !path.is_null() {
        // SAFETY: The caller provides size writable UTF-16 code units.
        unsafe { decode_path(slice::from_raw_parts_mut(path, size as usize)) }
    }
}
/// # Safety
/// `path` is null or was allocated by one of the exported path mappers.
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "system" fn FspPosixDeletePath(path: *mut c_void) {
    // SAFETY: Caller transfers a matching path allocation or null.
    unsafe { free(path) }
}

/// # Safety
/// `path` is a readable NUL-terminated UTF-16 string; `out` is writable.
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "system" fn FspPosixMapWindowsToPosixPathEx(
    path: *mut u16,
    out: *mut *mut u8,
    translate: u8,
) -> NTSTATUS {
    if path.is_null() || out.is_null() {
        return INVALID;
    }
    // SAFETY: caller guarantees the terminated path and writable out pointer.
    unsafe {
        *out = ptr::null_mut();
        let mut len = 0usize;
        while *path.add(len) != 0 {
            len += 1;
            if len >= u32::MAX as usize / 2 {
                return INVALID;
            }
        }
        let mut needed = 0u32;
        let status = RtlUnicodeToUTF8N(
            ptr::null_mut(),
            0,
            &mut needed,
            path,
            ((len + 1) * 2) as u32,
        );
        if status < 0 {
            return status;
        }
        let buf = alloc(needed as usize);
        if buf.is_null() {
            return NO_MEMORY;
        }
        let mut written = 0u32;
        let status = RtlUnicodeToUTF8N(
            buf.cast(),
            needed,
            &mut written,
            path,
            ((len + 1) * 2) as u32,
        );
        if status < 0 {
            free(buf.cast());
            return status;
        }
        if translate != 0 {
            let mut read = 0usize;
            let mut write = 0usize;
            while read < (written as usize).saturating_sub(1) {
                let c = *buf.add(read);
                if c == b'\\' {
                    *buf.add(write) = b'/';
                    read += 1;
                    write += 1;
                    continue;
                }
                if c == 0xef && read + 2 < (written as usize).saturating_sub(1) {
                    let a = *buf.add(read + 1);
                    let b = *buf.add(read + 2);
                    if a & 0xfc == 0x80 && b & 0xc0 == 0x80 {
                        let code = (((a & 3) as u16) << 6) | (b & 63) as u16;
                        if invalid(code) {
                            *buf.add(write) = code as u8;
                            read += 3;
                            write += 1;
                            continue;
                        }
                    }
                }
                *buf.add(write) = c;
                read += 1;
                write += 1;
            }
            *buf.add(write) = 0;
        }
        *out = buf;
        OK
    }
}
/// # Safety
/// `path` is a readable NUL-terminated UTF-8 string; `out` is writable.
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "system" fn FspPosixMapPosixToWindowsPathEx(
    path: *const u8,
    out: *mut *mut u16,
    translate: u8,
) -> NTSTATUS {
    if path.is_null() || out.is_null() {
        return INVALID;
    }
    // SAFETY: caller guarantees the terminated path and writable out pointer.
    unsafe {
        *out = ptr::null_mut();
        let mut len = 0usize;
        while *path.add(len) != 0 {
            len += 1;
            if len >= u32::MAX as usize - 1 {
                return INVALID;
            }
        }
        let mut needed = 0u32;
        let status = RtlUTF8ToUnicodeN(
            ptr::null_mut(),
            0,
            &mut needed,
            path.cast(),
            (len + 1) as u32,
        );
        if status < 0 {
            return status;
        }
        let buf = alloc(needed as usize);
        if buf.is_null() {
            return NO_MEMORY;
        }
        let mut written = 0u32;
        let status = RtlUTF8ToUnicodeN(
            buf.cast(),
            needed,
            &mut written,
            path.cast(),
            (len + 1) as u32,
        );
        if status < 0 {
            free(buf.cast());
            return status;
        }
        if translate != 0 && written >= 2 {
            decode_path(slice::from_raw_parts_mut(
                buf.cast(),
                written as usize / 2 - 1,
            ));
        }
        *out = buf.cast();
        OK
    }
}

fn permission_mask(mode: u32, perm: u32) -> u32 {
    let child = if mode & 0o41000 == 0o40000 { 0x40 } else { 0 };
    (if perm & 4 != 0 { 1 } else { 0 })
        | (if perm & 2 != 0 {
            0x100 | 2 | 4 | child
        } else {
            0
        })
        | (if perm & 1 != 0 { 0x20 } else { 0 })
}
unsafe fn copy_sid(p: PSID) -> &'static [u8] {
    // SAFETY: caller validates the SID and maintains its lifetime.
    unsafe { slice::from_raw_parts(p.cast(), RtlLengthSid(p) as usize) }
}
fn descriptor_parts(
    owner_len: usize,
    group_len: usize,
    mode: u32,
) -> (usize, usize, u32, u32, u32, u32, u32) {
    let op = (mode >> 6) & 7;
    let gp = (mode >> 3) & 7;
    let wp = mode & 7;
    let od = ((op ^ gp) & gp) | ((op ^ wp) & wp);
    let gd = (gp ^ wp) & wp;
    let acl_size = 8
        + 8
        + owner_len
        + if od != 0 { 8 + owner_len } else { 0 }
        + 8
        + group_len
        + if gd != 0 { 8 + group_len } else { 0 }
        + 20;
    (
        20 + owner_len + group_len + acl_size,
        acl_size,
        op,
        gp,
        wp,
        od,
        gd,
    )
}
fn write_posix_descriptor(dst: &mut [u8], os: &[u8], gs: &[u8], mode: u32) {
    let (_, acl_size, op, gp, wp, od, gd) = descriptor_parts(os.len(), gs.len(), mode);
    let world = [1u8, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
    dst[0] = 1;
    dst[2..4].copy_from_slice(&0x9004u16.to_le_bytes());
    let owner_off = 20usize;
    let group_off = owner_off + os.len();
    let acl_off = group_off + gs.len();
    dst[4..8].copy_from_slice(&(owner_off as u32).to_le_bytes());
    dst[8..12].copy_from_slice(&(group_off as u32).to_le_bytes());
    dst[16..20].copy_from_slice(&(acl_off as u32).to_le_bytes());
    dst[owner_off..group_off].copy_from_slice(os);
    dst[group_off..acl_off].copy_from_slice(gs);
    dst[acl_off] = 2;
    dst[acl_off + 2..acl_off + 4].copy_from_slice(&(acl_size as u16).to_le_bytes());
    dst[acl_off + 4..acl_off + 6]
        .copy_from_slice(&(3u16 + u16::from(od != 0) + u16::from(gd != 0)).to_le_bytes());
    let mut at = acl_off + 8;
    fn ace(dst: &mut [u8], at: &mut usize, kind: u8, mask: u32, sid: &[u8]) {
        let n = 8 + sid.len();
        dst[*at] = kind;
        dst[*at + 2..*at + 4].copy_from_slice(&(n as u16).to_le_bytes());
        dst[*at + 4..*at + 8].copy_from_slice(&mask.to_le_bytes());
        dst[*at + 8..*at + n].copy_from_slice(sid);
        *at += n;
    }
    const DEFAULT: u32 = 0x120088;
    const OWNER: u32 = DEFAULT | 0x10000 | 0x40000 | 0x80000 | 0x100 | 0x10;
    ace(
        dst,
        &mut at,
        0,
        OWNER | permission_mask(mode & !0o1000, op),
        os,
    );
    if od != 0 {
        ace(
            dst,
            &mut at,
            1,
            permission_mask(mode & !0o1000, od) & !0x100,
            os,
        );
    }
    ace(dst, &mut at, 0, DEFAULT | permission_mask(mode, gp), gs);
    if gd != 0 {
        ace(dst, &mut at, 1, permission_mask(mode, gd), gs);
    }
    ace(dst, &mut at, 0, DEFAULT | permission_mask(mode, wp), &world);
}

/// # Safety
/// `out` is writable kernel storage; call at PASSIVE_LEVEL.
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "system" fn FspPosixMapPermissionsToSecurityDescriptor(
    uid: u32,
    gid: u32,
    mode: u32,
    out: *mut PSECURITY_DESCRIPTOR,
) -> NTSTATUS {
    if out.is_null() {
        return INVALID;
    }
    // SAFETY: caller supplies writable output; all temporary buffers are owned.
    unsafe {
        *out = ptr::null_mut();
        let mut owner: PSID = ptr::null_mut();
        let mut group: PSID = ptr::null_mut();
        let a = FspPosixMapUidToSid(uid, &mut owner);
        if a < 0 {
            return a;
        }
        let b = FspPosixMapUidToSid(gid, &mut group);
        if b < 0 {
            release_generated_sid(owner);
            return b;
        }
        let os = copy_sid(owner);
        let gs = copy_sid(group);
        let (total, _, _, _, _, _, _) = descriptor_parts(os.len(), gs.len(), mode);
        let p = alloc(total);
        if p.is_null() {
            release_generated_sid(group);
            release_generated_sid(owner);
            return NO_MEMORY;
        }
        ptr::write_bytes(p, 0, total);
        let dst = slice::from_raw_parts_mut(p, total);
        write_posix_descriptor(dst, os, gs, mode);
        release_generated_sid(group);
        release_generated_sid(owner);
        *out = p.cast();
        OK
    }
}

fn rights_to_perm(mask: u32) -> u32 {
    (if mask & 1 != 0 { 4 } else { 0 })
        | (if mask & 6 == 6 { 2 } else { 0 })
        | (if mask & 0x20 != 0 { 1 } else { 0 })
}
unsafe fn canonical_mask(mut mask: u32) -> u32 {
    // SAFETY: WDK returns a static generic mapping for file objects.
    unsafe {
        let mapping = IoGetFileObjectGenericMapping();
        if mask & 0x80000000 != 0 {
            mask |= (*mapping).GenericRead;
        }
        if mask & 0x40000000 != 0 {
            mask |= (*mapping).GenericWrite;
        }
        if mask & 0x20000000 != 0 {
            mask |= (*mapping).GenericExecute;
        }
        if mask & 0x10000000 != 0 {
            mask |= (*mapping).GenericAll;
        }
        mask & 0x0fffffff
    }
}
/// # Safety
/// Security descriptor and output pointers are valid kernel objects. The low
/// bit of uid/gid pointers denotes an optional missing owner/group, as in C.
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "system" fn FspPosixMapSecurityDescriptorToPermissions(
    sd: PSECURITY_DESCRIPTOR,
    uid: *mut u32,
    gid: *mut u32,
    mode: *mut u32,
) -> NTSTATUS {
    if sd.is_null() || mode.is_null() {
        return INVALID;
    }
    let uid_optional = uid.addr() & 1 != 0;
    let gid_optional = gid.addr() & 1 != 0;
    let uid = uid.map_addr(|a| a & !1);
    let gid = gid.map_addr(|a| a & !1);
    if uid.is_null() || gid.is_null() {
        return INVALID;
    }
    // SAFETY: caller supplies the live descriptor and aligned output storage.
    unsafe {
        let original_uid = *uid;
        let original_gid = *gid;
        *uid = 0;
        *gid = 0;
        *mode = 0;
        if RtlValidSecurityDescriptor(sd) == 0 {
            return 0xc0000079u32 as i32;
        }
        let mut owner: PSID = ptr::null_mut();
        let mut group: PSID = ptr::null_mut();
        let mut defaulted = 0u8;
        let r = RtlGetOwnerSecurityDescriptor(sd, &mut owner, &mut defaulted);
        if r < 0 {
            return r;
        }
        let r = RtlGetGroupSecurityDescriptor(sd, &mut group, &mut defaulted);
        if r < 0 {
            return r;
        }
        let mut present = 0u8;
        let mut acl: PACL = ptr::null_mut();
        let r = RtlGetDaclSecurityDescriptor(sd, &mut present, &mut acl, &mut defaulted);
        if r < 0 {
            return r;
        }
        let mut u = original_uid;
        let mut g = original_gid;
        if !owner.is_null() || !uid_optional {
            let r = FspPosixMapSidToUid(owner, &mut u);
            if r < 0 {
                return r;
            }
        }
        if !group.is_null() || !gid_optional {
            let r = FspPosixMapSidToUid(group, &mut g);
            if r < 0 {
                return r;
            }
        }
        let mut result = 0o777;
        if !acl.is_null() {
            let world = AlignedSid([1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0]);
            let auth = AlignedSid([1, 1, 0, 0, 0, 0, 0, 5, 11, 0, 0, 0]);
            let mut allow = [0u32; 3];
            let mut deny = [0u32; 3];
            for index in 0..(*acl).AceCount as u32 {
                let mut ace: PVOID = ptr::null_mut();
                let r = RtlGetAce(acl, index, &mut ace);
                if r < 0 {
                    return r;
                }
                let p = ace.cast::<u8>();
                let typ = *p;
                if typ != 0 && typ != 1 {
                    continue;
                }
                let size = u16::from_le_bytes([*p.add(2), *p.add(3)]) as usize;
                if size < 16 {
                    return 0xc0000077u32 as i32;
                }
                let ace_sid = p.add(8).cast();
                if RtlValidSid(ace_sid) == 0 || RtlLengthSid(ace_sid) as usize > size - 8 {
                    return INVALID_SID;
                }
                let mask = canonical_mask(u32::from_le_bytes([
                    *p.add(4),
                    *p.add(5),
                    *p.add(6),
                    *p.add(7),
                ]));
                let everyone = RtlEqualSid(ace_sid, core::ptr::addr_of!(world.0).cast_mut().cast())
                    != 0
                    || RtlEqualSid(ace_sid, core::ptr::addr_of!(auth.0).cast_mut().cast()) != 0;
                let mut mapped = 0u32;
                if owner.is_null() || group.is_null() {
                    let r = FspPosixMapSidToUid(ace_sid, &mut mapped);
                    if r < 0 {
                        return r;
                    }
                }
                let owner_match = everyone
                    || if owner.is_null() {
                        u == mapped
                    } else {
                        RtlEqualSid(owner, ace_sid) != 0
                    };
                let group_match = everyone
                    || if group.is_null() {
                        g == mapped
                    } else {
                        RtlEqualSid(group, ace_sid) != 0
                    };
                for (i, yes) in [owner_match, group_match, everyone].into_iter().enumerate() {
                    if yes {
                        if typ == 0 {
                            allow[i] |= mask & !deny[i]
                        } else {
                            deny[i] |= mask & !allow[i]
                        }
                    }
                }
            }
            result = (rights_to_perm(allow[0]) << 6)
                | (rights_to_perm(allow[1]) << 3)
                | rights_to_perm(allow[2]);
            if allow[0] & 0x40 != 0
                && ((allow[1] & 0x40 == 0 && result & 0o20 != 0)
                    || (allow[2] & 0x40 == 0 && result & 2 != 0))
            {
                result |= 0o1000;
            }
        }
        *uid = u;
        *gid = g;
        *mode = result;
        OK
    }
}

const fn wide<const N: usize>(s: &[u8]) -> [u16; N] {
    let mut out = [0u16; N];
    let mut i = 0;
    while i < N {
        out[i] = s[i] as u16;
        i += 1;
    }
    out
}
const ACCOUNT_PATH_RAW: &[u8] = b"\\Registry\\Machine\\SECURITY\\Policy\\PolAcDmS";
const PRIMARY_PATH_RAW: &[u8] = b"\\Registry\\Machine\\SECURITY\\Policy\\PolPrDmS";
static ACCOUNT_PATH: [u16; ACCOUNT_PATH_RAW.len()] = wide(ACCOUNT_PATH_RAW);
static PRIMARY_PATH: [u16; PRIMARY_PATH_RAW.len()] = wide(PRIMARY_PATH_RAW);
#[repr(C, align(4))]
struct DomainSid {
    bytes: [u8; 68],
    valid: bool,
}
static mut DOMAIN_ONCE: _RTL_RUN_ONCE = _RTL_RUN_ONCE {
    Ptr: ptr::null_mut(),
};
static mut ACCOUNT_DOMAIN: DomainSid = DomainSid {
    bytes: [0; 68],
    valid: false,
};
static mut PRIMARY_DOMAIN: DomainSid = DomainSid {
    bytes: [0; 68],
    valid: false,
};
#[repr(C, align(4))]
struct RegistryValue([u8; 80]);
unsafe fn read_domain(path: &[u16], dest: *mut DomainSid) {
    // SAFETY: called exactly once under RTL_RUN_ONCE at PASSIVE_LEVEL.
    unsafe {
        let mut name = UNICODE_STRING {
            Length: (path.len() * 2) as u16,
            MaximumLength: (path.len() * 2) as u16,
            Buffer: path.as_ptr().cast_mut(),
        };
        let mut oa: OBJECT_ATTRIBUTES = core::mem::zeroed();
        oa.Length = core::mem::size_of::<OBJECT_ATTRIBUTES>() as u32;
        oa.ObjectName = &mut name;
        oa.Attributes = 0x240;
        let mut key: HANDLE = ptr::null_mut();
        if ZwOpenKey(&mut key, 1, &mut oa) < 0 {
            return;
        }
        let mut value = RegistryValue([0; 80]);
        let mut len = 0u32;
        let mut empty = UNICODE_STRING {
            Length: 0,
            MaximumLength: 0,
            Buffer: ptr::null_mut(),
        };
        let status = ZwQueryValueKey(
            key,
            &mut empty,
            _KEY_VALUE_INFORMATION_CLASS_KeyValuePartialInformation,
            value.0.as_mut_ptr().cast(),
            80,
            &mut len,
        );
        ZwClose(key);
        if status < 0 || len < 12 {
            return;
        }
        let typ = u32::from_le_bytes(value.0[4..8].try_into().unwrap());
        let size = u32::from_le_bytes(value.0[8..12].try_into().unwrap()) as usize;
        if typ != 0
            || !(12..=68).contains(&size)
            || 12 + size > len as usize
            || RtlValidSid(value.0.as_mut_ptr().add(12).cast()) == 0
            || RtlLengthSid(value.0.as_mut_ptr().add(12).cast()) as usize > size
        {
            return;
        }
        ptr::copy_nonoverlapping(
            value.0.as_ptr().add(12),
            ptr::addr_of_mut!((*dest).bytes).cast(),
            size,
        );
        (*dest).valid = true;
    }
}
unsafe extern "C" fn init_domain_callback(_: PRTL_RUN_ONCE, _: PVOID, _: *mut PVOID) -> u32 {
    // SAFETY: RTL_RUN_ONCE invokes this callback once before publishing the state.
    unsafe {
        read_domain(&ACCOUNT_PATH, ptr::addr_of_mut!(ACCOUNT_DOMAIN));
        read_domain(&PRIMARY_PATH, ptr::addr_of_mut!(PRIMARY_DOMAIN));
    }
    1
}
unsafe fn init_domains() {
    // SAFETY: static run-once storage is zero-initialized and this callback has
    // the WDK initialization signature. Exported APIs run at PASSIVE_LEVEL.
    unsafe {
        RtlRunOnceExecuteOnce(
            ptr::addr_of_mut!(DOMAIN_ONCE),
            Some(init_domain_callback),
            ptr::null_mut(),
            ptr::null_mut(),
        );
    }
}
unsafe fn domain_for_uid(uid: u32) -> Option<(*const u8, u32)> {
    // SAFETY: init_domains has completed and run-once state is immutable.
    unsafe {
        let (d, rid) = if (0x30000..0x40000).contains(&uid) {
            (ptr::addr_of!(ACCOUNT_DOMAIN), uid - 0x30000)
        } else if (0x100000..0xff000000).contains(&uid) {
            (ptr::addr_of!(PRIMARY_DOMAIN), uid - 0x100000)
        } else {
            return None;
        };
        if !(*d).valid {
            return None;
        }
        let p = ptr::addr_of!((*d).bytes).cast::<u8>();
        if *p != 1
            || *p.add(1) != 4
            || *p.add(7) != 5
            || u32::from_le_bytes([*p.add(8), *p.add(9), *p.add(10), *p.add(11)]) != 21
        {
            return None;
        }
        Some((p, rid))
    }
}
unsafe fn domain_uid(sid: *const u8, count: usize, rid: u32) -> Option<u32> {
    // SAFETY: caller validates SID; run-once domain buffers are immutable.
    unsafe {
        if count != 5 {
            return None;
        }
        for (d, base) in [
            (ptr::addr_of!(PRIMARY_DOMAIN), 0x100000u32),
            (ptr::addr_of!(ACCOUNT_DOMAIN), 0x30000u32),
        ] {
            if !(*d).valid {
                continue;
            }
            let p = ptr::addr_of!((*d).bytes).cast::<u8>();
            if *p == 1
                && *p.add(1) == 4
                && slice::from_raw_parts(p.add(2), 6) == slice::from_raw_parts(sid.add(2), 6)
                && slice::from_raw_parts(p.add(8), 16) == slice::from_raw_parts(sid.add(8), 16)
            {
                return Some(base.wrapping_add(rid));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn posix_names_transform_and_preserve_other_unicode() {
        let mut path = [b'a' as u16, b'/' as u16, b':' as u16, 0x00e9, 0xf041];
        decode_path(&mut path);
        assert_eq!(path, [b'a' as u16, b'\\' as u16, 0xf03a, 0x00e9, 0xf041]);
        encode_path(&mut path);
        assert_eq!(
            path,
            [b'a' as u16, b'/' as u16, b':' as u16, 0x00e9, b'A' as u16]
        );
    }
    #[test]
    fn security_descriptor_layout_includes_required_deny_aces() {
        let owner = [1u8, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
        let group = [1u8, 1, 0, 0, 0, 0, 0, 5, 19, 0, 0, 0];
        for (mode, expected_len, ace_count) in [(0o777, 112, 3u16), (0o507, 152, 5u16)] {
            let (len, _, _, _, _, _, _) = descriptor_parts(owner.len(), group.len(), mode);
            assert_eq!(len, expected_len);
            let mut buf = [0u8; 152];
            write_posix_descriptor(&mut buf[..len], &owner, &group, mode);
            assert_eq!(
                winfsp_driver::ops::validate_security_descriptor(&buf[..len]),
                Ok(())
            );
            let acl = u32::from_le_bytes(buf[16..20].try_into().unwrap()) as usize;
            assert_eq!(
                u16::from_le_bytes(buf[acl + 4..acl + 6].try_into().unwrap()),
                ace_count
            );
        }
    }
    #[test]
    fn sid_and_permission_mapping_match_well_known_cases() {
        assert_eq!(uid_components(18), Some((5, [18, 0], 1)));
        assert_eq!(uid_components(545), Some((5, [32, 545], 2)));
        assert_eq!(uid_components(65534), None);
        assert_eq!(sid_uid(5, &[32, 545]), 545);
        assert_eq!(sid_uid(16, &[4096]), 0x61000);
        assert_eq!(permission_mask(0o40000, 2), 0x146);
        assert_eq!(permission_mask(0o41000, 2), 0x106);
        assert_eq!(rights_to_perm(1 | 2 | 4 | 0x20), 7);
    }
}
