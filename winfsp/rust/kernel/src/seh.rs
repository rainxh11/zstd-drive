//! x64 Windows exception scopes. Only the OS call may raise.
use core::{arch::global_asm, ffi::c_void, ptr};
use winfsp_driver::status::Status;
type Word = *mut c_void;
#[repr(C)]
struct Frame {
    args: [Word; 10],
    result: Word,
}
const _: () = assert!(core::mem::offset_of!(Frame, result) == 80);
impl Frame {
    fn new<const N: usize>(args: [Word; N]) -> Self {
        const { assert!(N <= 10) }
        let mut f = Self {
            args: [ptr::null_mut(); 10],
            result: ptr::null_mut(),
        };
        f.args[..N].copy_from_slice(&args);
        f
    }
}
// RBX holds the frame across the call. 80 bytes include 32 bytes of home
// space and six stack arguments. The nop keeps the return address inside
// the guarded range. The landing pad gets the exception code in EAX and
// marks bit 32 so exception code zero is distinguishable from success.
macro_rules! boundary {
    ($name:ident, $target:path) => {
        global_asm!(concat!(
            ".text\n.p2align 4\n.globl ",stringify!($name),"\n",
            ".seh_proc ",stringify!($name),"\n",stringify!($name),":\n",
            ".seh_handler __C_specific_handler, @unwind, @except\n",
            "push rbx\n.seh_pushreg rbx\nsub rsp,80\n.seh_stackalloc 80\n.seh_endprologue\n",
            "mov rbx,rcx\n",
            "mov rax,[rbx+32]\nmov [rsp+32],rax\n",
            "mov rax,[rbx+40]\nmov [rsp+40],rax\n",
            "mov rax,[rbx+48]\nmov [rsp+48],rax\n",
            "mov rax,[rbx+56]\nmov [rsp+56],rax\n",
            "mov rax,[rbx+64]\nmov [rsp+64],rax\n",
            "mov rax,[rbx+72]\nmov [rsp+72],rax\n",
            "mov rcx,[rbx]\nmov rdx,[rbx+8]\nmov r8,[rbx+16]\nmov r9,[rbx+24]\n",
            ".Lstart_",stringify!($name),":\ncall {target}\nnop\n.Lend_",stringify!($name),":\n",
            "mov [rbx+80],rax\nxor eax,eax\njmp 5f\n",
            ".Lcatch_",stringify!($name),":\nmov eax,eax\nbts rax,32\n",
            "5:\nadd rsp,80\npop rbx\nret\n",
            ".seh_handlerdata\n.long 1\n.rva .Lstart_",stringify!($name),", .Lend_",stringify!($name),
            "\n.long 1\n.rva .Lcatch_",stringify!($name),"\n.text\n.seh_endproc\n"
        ), target=sym $target);
        unsafe extern "system" {fn $name(frame:*mut Frame)->u64;}
    };
}
macro_rules! invoke {
    ($entry:ident,$args:expr) => {{
        let mut frame = Frame::new($args);
        // SAFETY: private callers uphold the named operation's contract.
        // The boundary retains no pointer to frame.
        let ex = unsafe { $entry(&mut frame) };
        if ex == 0 {
            Ok(frame.result)
        } else {
            Err(Status(ex as u32))
        }
    }};
}
unsafe extern "C" {
    fn memmove(dst: Word, src: *const c_void, len: usize) -> Word;
}
boundary!(guard_memmove, memmove);

/// Copy between an OS buffer and a potentially faulting process mapping.
/// # Safety
/// Both address ranges must belong to this transfer, with no live Rust
/// references to the destination. The current process must own the mapping.
pub unsafe fn copy(dst: Word, src: *const c_void, len: usize) -> Result<(), Status> {
    if len == 0 {
        return Ok(());
    }
    invoke!(guard_memmove, [dst, src.cast_mut(), len as Word]).map(|_| ())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn RaiseException(code: u32, flags: u32, count: u32, args: *const usize);
    }
    unsafe extern "system" fn ten(
        a: usize,
        b: usize,
        c: usize,
        d: usize,
        e: usize,
        f: usize,
        g: usize,
        h: usize,
        i: usize,
        j: usize,
    ) -> usize {
        a + 2 * b + 3 * c + 4 * d + 5 * e + 6 * f + 7 * g + 8 * h + 9 * i + 10 * j
    }
    boundary!(winfsp_test_raise, RaiseException);
    boundary!(winfsp_test_ten, ten);
    #[test]
    fn copy_respects_transfer_length() {
        let input = [7u8, 8, 9, 10];
        let mut out = [0u8; 4];
        // SAFETY: both live arrays have room for three bytes.
        unsafe { copy(out.as_mut_ptr().cast(), input.as_ptr().cast(), 3) }.unwrap();
        assert_eq!(out, [7, 8, 9, 0]);
    }
    #[test]
    fn preserves_arguments_and_returns_exception_codes() {
        for code in [0xe0420001u32, 0xe0420002, 0xe0420003] {
            let result = invoke!(
                winfsp_test_raise,
                [
                    code as Word,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut()
                ]
            );
            assert_eq!(result, Err(Status(code)));
            let args = core::array::from_fn::<_, 10, _>(|i| (i + 1) as Word);
            assert_eq!(invoke!(winfsp_test_ten, args).unwrap().addr(), 385);
        }
    }
}

// The WDK declarations have integer/pointer arguments only. Each generated
// entry checks its signature against the actual WDK at compile time.
#[cfg(not(test))]
#[allow(non_snake_case, clippy::too_many_arguments)]
pub mod guarded {
    use super::*;
    use crate::wdk::{self, *};

    macro_rules! ddi {
        ($entry:ident,$name:ident,($($arg:ident:$ty:ty => $value:expr),*) -> $ret:ty, $convert:expr) => {
            const _:unsafe extern "C" fn($($ty),*)->$ret = wdk::$name;
            boundary!($entry,wdk::$name);
            #[doc=concat!("Invoke ",stringify!($name)," with Windows exception translation.\n\n# Safety\nThe caller must uphold the WDK pointer, lifetime and IRQL contract for this operation. No Rust callback may unwind across it.")]
            pub unsafe fn $name($($arg:$ty),*)->Result<$ret,Status>{
                let result=invoke!($entry,[$(($value) as Word),*])?;
                Ok(($convert)(result))
            }
        };
    }

    ddi!(guard_MmProbeAndLockPages, MmProbeAndLockPages, (MemoryDescriptorList: PMDL => MemoryDescriptorList, AccessMode: KPROCESSOR_MODE => AccessMode, Operation: LOCK_OPERATION => Operation) -> (), |_:Word|());
    ddi!(guard_MmMapLockedPagesSpecifyCache, MmMapLockedPagesSpecifyCache, (MemoryDescriptorList: PMDL => MemoryDescriptorList, AccessMode: KPROCESSOR_MODE => AccessMode, CacheType: MEMORY_CACHING_TYPE => CacheType, RequestedAddress: PVOID => RequestedAddress, BugCheckOnFailure: ULONG => BugCheckOnFailure, Priority: ULONG => Priority) -> PVOID, |v:Word|v);
    ddi!(guard_CcInitializeCacheMap, CcInitializeCacheMap, (FileObject: PFILE_OBJECT => FileObject, FileSizes: PCC_FILE_SIZES => FileSizes, PinAccess: BOOLEAN => PinAccess, Callbacks: PCACHE_MANAGER_CALLBACKS => Callbacks, LazyWriteContext: PVOID => LazyWriteContext) -> (), |_:Word|());
    ddi!(guard_CcSetFileSizes, CcSetFileSizes, (FileObject: PFILE_OBJECT => FileObject, FileSizes: PCC_FILE_SIZES => FileSizes) -> (), |_:Word|());
    ddi!(guard_CcCopyRead, CcCopyRead, (FileObject: PFILE_OBJECT => FileObject, FileOffset: PLARGE_INTEGER => FileOffset, Length: ULONG => Length, Wait: BOOLEAN => Wait, Buffer: PVOID => Buffer, IoStatus: PIO_STATUS_BLOCK => IoStatus) -> BOOLEAN, |v:Word|v.addr() as BOOLEAN);
    ddi!(guard_CcCopyWrite, CcCopyWrite, (FileObject: PFILE_OBJECT => FileObject, FileOffset: PLARGE_INTEGER => FileOffset, Length: ULONG => Length, Wait: BOOLEAN => Wait, Buffer: PVOID => Buffer) -> BOOLEAN, |v:Word|v.addr() as BOOLEAN);
    ddi!(guard_CcMdlRead, CcMdlRead, (FileObject: PFILE_OBJECT => FileObject, FileOffset: PLARGE_INTEGER => FileOffset, Length: ULONG => Length, MdlChain: *mut PMDL => MdlChain, IoStatus: PIO_STATUS_BLOCK => IoStatus) -> (), |_:Word|());
    ddi!(guard_CcMdlReadComplete, CcMdlReadComplete, (FileObject: PFILE_OBJECT => FileObject, MdlChain: PMDL => MdlChain) -> (), |_:Word|());
    ddi!(guard_CcPrepareMdlWrite, CcPrepareMdlWrite, (FileObject: PFILE_OBJECT => FileObject, FileOffset: PLARGE_INTEGER => FileOffset, Length: ULONG => Length, MdlChain: *mut PMDL => MdlChain, IoStatus: PIO_STATUS_BLOCK => IoStatus) -> (), |_:Word|());
    ddi!(guard_CcMdlWriteComplete, CcMdlWriteComplete, (FileObject: PFILE_OBJECT => FileObject, FileOffset: PLARGE_INTEGER => FileOffset, MdlChain: PMDL => MdlChain) -> (), |_:Word|());
    ddi!(guard_CcMdlWriteAbort, CcMdlWriteAbort, (FileObject: PFILE_OBJECT => FileObject, MdlChain: PMDL => MdlChain) -> (), |_:Word|());
    ddi!(guard_CcFlushCache, CcFlushCache, (SectionObjectPointer: PSECTION_OBJECT_POINTERS => SectionObjectPointer, FileOffset: PLARGE_INTEGER => FileOffset, Length: ULONG => Length, IoStatus: PIO_STATUS_BLOCK => IoStatus) -> (), |_:Word|());
    ddi!(guard_SeQuerySecurityDescriptorInfo, SeQuerySecurityDescriptorInfo, (SecurityInformation: PSECURITY_INFORMATION => SecurityInformation, SecurityDescriptor: PSECURITY_DESCRIPTOR => SecurityDescriptor, Length: PULONG => Length, ObjectsSecurityDescriptor: *mut PSECURITY_DESCRIPTOR => ObjectsSecurityDescriptor) -> NTSTATUS, |v:Word|v.addr() as NTSTATUS);
    ddi!(guard_FsRtlNotifyInitializeSync, FsRtlNotifyInitializeSync, (NotifySync: *mut PNOTIFY_SYNC => NotifySync) -> (), |_:Word|());
    ddi!(guard_FsRtlNotifyFullChangeDirectory, FsRtlNotifyFullChangeDirectory, (NotifySync: PNOTIFY_SYNC => NotifySync, NotifyList: PLIST_ENTRY => NotifyList, FsContext: PVOID => FsContext, FullDirectoryName: PSTRING => FullDirectoryName, WatchTree: BOOLEAN => WatchTree, IgnoreBuffer: BOOLEAN => IgnoreBuffer, CompletionFilter: ULONG => CompletionFilter, NotifyIrp: PIRP => NotifyIrp, TraverseCallback: PCHECK_FOR_TRAVERSE_ACCESS => TraverseCallback.map_or(ptr::null_mut(), |callback| callback as Word), SubjectContext: PSECURITY_SUBJECT_CONTEXT => SubjectContext) -> (), |_:Word|());
    ddi!(guard_FsRtlNotifyFullReportChange, FsRtlNotifyFullReportChange, (NotifySync: PNOTIFY_SYNC => NotifySync, NotifyList: PLIST_ENTRY => NotifyList, FullTargetName: PSTRING => FullTargetName, TargetNameOffset: USHORT => TargetNameOffset, StreamName: PSTRING => StreamName, NormalizedParentName: PSTRING => NormalizedParentName, FilterMatch: ULONG => FilterMatch, Action: ULONG => Action, TargetContext: PVOID => TargetContext) -> (), |_:Word|());
    ddi!(guard_FsRtlOplockBreakH, FsRtlOplockBreakH, (Oplock: POPLOCK => Oplock, Irp: PIRP => Irp, Flags: ULONG => Flags, Context: PVOID => Context, CompletionRoutine: POPLOCK_WAIT_COMPLETE_ROUTINE => CompletionRoutine.map_or(ptr::null_mut(), |callback| callback as Word), PostIrpRoutine: POPLOCK_FS_PREPOST_IRP => PostIrpRoutine.map_or(ptr::null_mut(), |callback| callback as Word)) -> NTSTATUS, |v:Word|v.addr() as NTSTATUS);
    ddi!(guard_FsRtlCheckOplock, FsRtlCheckOplock, (Oplock: POPLOCK => Oplock, Irp: PIRP => Irp, Context: PVOID => Context, CompletionRoutine: POPLOCK_WAIT_COMPLETE_ROUTINE => CompletionRoutine.map_or(ptr::null_mut(), |callback| callback as Word), PostIrpRoutine: POPLOCK_FS_PREPOST_IRP => PostIrpRoutine.map_or(ptr::null_mut(), |callback| callback as Word)) -> NTSTATUS, |v:Word|v.addr() as NTSTATUS);
    ddi!(guard_FsRtlCheckOplockEx, FsRtlCheckOplockEx, (Oplock: POPLOCK => Oplock, Irp: PIRP => Irp, Flags: ULONG => Flags, Context: PVOID => Context, CompletionRoutine: POPLOCK_WAIT_COMPLETE_ROUTINE => CompletionRoutine.map_or(ptr::null_mut(), |callback| callback as Word), PostIrpRoutine: POPLOCK_FS_PREPOST_IRP => PostIrpRoutine.map_or(ptr::null_mut(), |callback| callback as Word)) -> NTSTATUS, |v:Word|v.addr() as NTSTATUS);
    ddi!(guard_FsRtlOplockFsctrl, FsRtlOplockFsctrl, (Oplock: POPLOCK => Oplock, Irp: PIRP => Irp, OpenCount: ULONG => OpenCount) -> NTSTATUS, |v:Word|v.addr() as NTSTATUS);
    ddi!(guard_FsRtlIsNameInExpression, FsRtlIsNameInExpression, (Expression: PUNICODE_STRING => Expression, Name: PUNICODE_STRING => Name, IgnoreCase: BOOLEAN => IgnoreCase, UpcaseTable: PWCH => UpcaseTable) -> BOOLEAN, |v:Word|v.addr() as BOOLEAN);
    ddi!(guard_FsRtlProcessFileLock, FsRtlProcessFileLock, (FileLock: PFILE_LOCK => FileLock, Irp: PIRP => Irp, Context: PVOID => Context) -> NTSTATUS, |v:Word|v.addr() as NTSTATUS);
    ddi!(guard_CcPurgeCacheSection, CcPurgeCacheSection, (SectionObjectPointer: PSECTION_OBJECT_POINTERS => SectionObjectPointer, FileOffset: PLARGE_INTEGER => FileOffset, Length: ULONG => Length, Flags: ULONG => Flags) -> BOOLEAN, |v:Word|v.addr() as BOOLEAN);
    ddi!(guard_CcCoherencyFlushAndPurgeCache, CcCoherencyFlushAndPurgeCache, (SectionObjectPointer: PSECTION_OBJECT_POINTERS => SectionObjectPointer, FileOffset: PLARGE_INTEGER => FileOffset, Length: ULONG => Length, IoStatus: PIO_STATUS_BLOCK => IoStatus, Flags: ULONG => Flags) -> (), |_:Word|());
    ddi!(guard_ProbeForRead, ProbeForRead, (Address: *mut ::core::ffi::c_void => Address, Length: SIZE_T => Length, Alignment: ULONG => Alignment) -> (), |_:Word|());
    ddi!(guard_ProbeForWrite, ProbeForWrite, (Address: *mut ::core::ffi::c_void => Address, Length: SIZE_T => Length, Alignment: ULONG => Alignment) -> (), |_:Word|());
}
