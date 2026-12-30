/* Run only local data transformations from the pinned source. */
#include <sys/driver.h>
extern int __cdecl puts(const char *);
static UCHAR table[128];
#undef LEGAL_ANSI_CHARACTER_ARRAY
#define LEGAL_ANSI_CHARACTER_ARRAY table
#undef FsRtlIsLeadDbcsCharacter
#define FsRtlIsLeadDbcsCharacter(ch) ((UCHAR)(ch) == 0x81)
#undef ALLOC_PRAGMA
/* These unused routines require kernel calls. Fail if ever reached by a case. */
__declspec(noreturn) void __cdecl abort(void);
#define FsRtlIsNameInExpression(...) (abort(), FALSE)
#undef FspAllocNonPaged
#define FspAllocNonPaged(...) (abort(), (PVOID)0)
#undef FspFree
#define FspFree(...) abort()
#include <sys/sxs.c>
#include <sys/name.c>
#include <sys/statistics.c>
ULONG FspProcessorCount = 2;
C_ASSERT(__alignof(IRP) == 16);
C_ASSERT(__alignof(FSP_FSCTL_TRANSACT_REQ) == 8);
C_ASSERT(__alignof(FSP_STATISTICS) == 64);
C_ASSERT(sizeof(FSP_FSCTL_TRANSACT_REQ_HEADER) == 64);
C_ASSERT(FIELD_OFFSET(FSP_FSCTL_VOLUME_PARAMS, Prefix) == 40);
C_ASSERT(FIELD_OFFSET(FSP_FSCTL_VOLUME_PARAMS, FileSystemName) == 424);
C_ASSERT(FIELD_OFFSET(FSP_FSCTL_VOLUME_PARAMS, VolumeInfoTimeout) == 460);
C_ASSERT(FIELD_OFFSET(FSP_FSCTL_TRANSACT_REQ, FileName) == 80);
C_ASSERT(IO_TYPE_IRP == 6);
C_ASSERT(FspFileNodeFileKind == 0x425a);
/* Use a local address range for the two local IRPs in this console program. */
#undef MM_SYSTEM_RANGE_START
#define MM_SYSTEM_RANGE_START ((PVOID)0x10000)
#include <propagate.h>

static void emit(const void *data, SIZE_T count)
{
    const UCHAR *p = data;
    const char digits[] = "0123456789abcdef";
    char s[1025];
    for (SIZE_T i = 0; i < count; i++) {
        s[2*i] = digits[p[i]>>4];
        s[2*i+1] = digits[p[i]&15];
    }
    s[2*count] = 0;
    puts(s);
}

#include "operations.h"
int main(void)
{
    ULONG layout[] = {
        sizeof(IRP), FIELD_OFFSET(IRP,Tail.Overlay.DriverContext),
        sizeof(FSP_FSCTL_TRANSACT_REQ), sizeof(FSP_FSCTL_TRANSACT_RSP),
        FIELD_OFFSET(FSP_FSCTL_TRANSACT_REQ,Req.Write),
        FIELD_OFFSET(FSP_FSCTL_TRANSACT_RSP,Rsp.Write.FileInfo.FileSize),
        sizeof(FILESYSTEM_STATISTICS), sizeof(FSP_STATISTICS), sizeof(FAT_STATISTICS),
        FSRTL_FAST_IO_TOP_LEVEL_IRP, FSRTL_MAX_TOP_LEVEL_IRP_FLAG,
        IRP_MJ_READ, IRP_MJ_WRITE, IRP_PAGING_IO, IRP_NOCACHE, IRP_MN_COMPLETE, FO_CACHE_SUPPORTED
    };
    emit(layout, sizeof layout);
    __declspec(align(16)) FSP_FSCTL_TRANSACT_REQ req = {0};
    IRP irp = {0};
    for (ULONG f = 0; f < 16; ++f) {
        FspIrpSetRequest(&irp, &req);
        FspIrpSetFlags(&irp, f&3);
        FspIrpSetTopFlags(&irp, f>>2);
        FspIrpInitializeTransfer(&irp);
        if (FspIrpRequest(&irp)) return 1;
        UCHAR result[] = { (UCHAR)FspIrpFlags(&irp), (UCHAR)FspIrpTopFlags(&irp), 0, 0 };
        FspIrpSetTopFlags(&irp, f>>2);
        FspIrpSetRequest(&irp, &req);
        FspIrpSetFlags(&irp, f&3);
        if (FspIrpRequest(&irp) != &req) return 2;
        result[2] = (UCHAR)FspIrpFlags(&irp);
        result[3] = (UCHAR)FspIrpTopFlags(&irp);
        emit(result,sizeof result);
    }
    for (unsigned write=0; write<2; write++) {
        RtlZeroMemory(&req, sizeof req);
        req.Size = sizeof req;
        req.Hint = 0x123456789abcdef0;
        req.Kind = write ? FspFsctlTransactWriteKind : FspFsctlTransactReadKind;
        req.Req.Write.UserContext = 23;
        req.Req.Write.UserContext2 = 37;
        req.Req.Write.Address = 0x76543210;
        req.Req.Write.Offset = 0x100000000;
        req.Req.Write.Length = 65535;
        req.Req.Write.Key = 41;
        req.Req.Write.ConstrainedIo = write;
        emit(&req,sizeof req);
    }
    UNICODE_STRING service = RTL_CONSTANT_STRING(L"\\Driver\\WinFsp+20261230T192145Z");
    FspSxsIdentInitialize(&service);
    emit(FspSxsIdent()->Buffer, FspSxsIdent()->Length);
    emit(FspSxsSuffix()->Buffer, FspSxsSuffix()->Length);
    for (unsigned i=0; i<128; i++) table[i] = i=='*' ? 8 : (i=='!' ? 16 : 5);
    UNICODE_STRING paths[] = {
        RTL_CONSTANT_STRING(L"\\"), RTL_CONSTANT_STRING(L"bad\\\\dir"),
        RTL_CONSTANT_STRING(L"\\a\\b::$DaTa"), RTL_CONSTANT_STRING(L"x:s!"),
        RTL_CONSTANT_STRING(L"x:"), RTL_CONSTANT_STRING(L"*.vhdx"),
        RTL_CONSTANT_STRING(L"a:b:c"), RTL_CONSTANT_STRING(L"ab\\"),
        RTL_CONSTANT_STRING(L"z:ab\\cd"), RTL_CONSTANT_STRING(L"\x1234"),
    };
    for (unsigned i=0; i<RTL_NUMBER_OF(paths); i++) {
        UNICODE_STRING remain, suffix, stream={0};
        ULONG type=0;
        FspFileNameSuffix(&paths[i], &remain, &suffix);
        BOOLEAN valid=FspFileNameIsValid(&paths[i], 12, &stream, &type);
        UCHAR out[] = {valid, FspFileNameIsValidPattern(&paths[i],12),
            (UCHAR)remain.Length,(UCHAR)suffix.Length,valid?(UCHAR)stream.Length:0,valid?(UCHAR)type:0};
        emit(out,sizeof out);
    }
    __declspec(align(64)) UCHAR raw[2 * sizeof(FSP_STATISTICS)] = {0};
    FSP_STATISTICS *stats = (FSP_STATISTICS *)raw;
    for (ULONG i=0; i<2; i++) {
        stats[i].Base.FileSystemType=FILESYSTEM_STATISTICS_TYPE_FAT;
        stats[i].Base.Version=1;
        stats[i].Base.SizeOfCompleteStructure=sizeof *stats;
    }
    UCHAR output[512];
    ULONG sizes[]={0,55,56,57,127,128,255,256,300};
    for (ULONG i=0; i<RTL_NUMBER_OF(sizes); i++) {
        ULONG n=sizes[i];
        NTSTATUS status=FspStatisticsCopy(stats,output,&n);
        ULONG pair[]={status,n};
        emit(pair,sizeof pair);
        if (n) emit(output,n);
    }
    IRP parent={0};
    IO_STACK_LOCATION current={0}, outer={0};
    FILE_OBJECT childFile={0}, parentFile={0};
    FSP_FILE_NODE node={0};
    irp.Tail.Overlay.CurrentStackLocation=&current;
    parent.Tail.Overlay.CurrentStackLocation=&outer;
    parent.StackCount=1;
    current.FileObject=&childFile;
    childFile.FsContext=&node;
    for (unsigned scenario=0; scenario<8; scenario++) {
        UCHAR inherited[16];
        parent.Type=scenario==3 ? 0 : IO_TYPE_IRP;
        parent.CurrentLocation=scenario==4 ? 2 : 1;
        node.Header.NodeTypeCode=scenario==5 ? 0 : FspFileNodeFileKind;
        outer.FileObject=scenario==6 ? 0 : &parentFile;
        parentFile.FsContext=scenario==7 ? 0 : &node;
        PIRP top=scenario==1 ? (PIRP)FSRTL_FAST_IO_TOP_LEVEL_IRP :
            (scenario==2 ? (PIRP)FSRTL_CACHE_TOP_LEVEL_IRP : &parent);
        for(unsigned bits=0;bits<16;bits++) {
            FspIrpSetFlags(&parent,bits&3);
            FspIrpSetTopFlags(&parent,bits>>2);
            FspIrpInitializeTransfer(&irp);
            FspPropagateTopFlags(&irp,top);
            inherited[bits]=(UCHAR)FspIrpTopFlags(&irp);
        }
        emit(inherited,sizeof inherited);
    }
    operations();
    return 0;
}
