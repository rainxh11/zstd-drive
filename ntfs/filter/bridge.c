// WDK macros, object lifetimes and kernel thread trampolines. Policy, index,
// cache, compression and all commit decisions live in the Rust filter.
#include <fltKernel.h>

typedef struct { PFLT_INSTANCE instance; HANDLE handle; PFILE_OBJECT file; } ZdFile;
typedef struct { LONGLONG id, size, write, access; ULONG attr, links; } ZdInfo;
NTSTATUS zd_info(ZdFile *f, ZdInfo *out) {
    FILE_BASIC_INFORMATION b;
    FILE_STANDARD_INFORMATION s;
    FILE_INTERNAL_INFORMATION i;
    NTSTATUS rc = FltQueryInformationFile(f->instance,f->file,&b,sizeof b,FileBasicInformation,NULL);
    if (!NT_SUCCESS(rc)) return rc;
    rc = FltQueryInformationFile(f->instance,f->file,&s,sizeof s,FileStandardInformation,NULL);
    if (!NT_SUCCESS(rc)) return rc;
    rc = FltQueryInformationFile(f->instance,f->file,&i,sizeof i,FileInternalInformation,NULL);
    if (!NT_SUCCESS(rc)) return rc;
    out->id=i.IndexNumber.QuadPart; out->size=s.EndOfFile.QuadPart;
    out->write=b.LastWriteTime.QuadPart; out->access=b.LastAccessTime.QuadPart;
    out->attr=b.FileAttributes; out->links=s.NumberOfLinks;
    return STATUS_SUCCESS;
}
void zd_close(ZdFile *f) {
    ObDereferenceObject(f->file);
    FltClose(f->handle);
    FltObjectDereference(f->instance);
}
// mode 0 exclusive ordinary stream, 1 directory, 2 create ADS,
// 3 read ADS, 4 update ADS, 5 restore ADS. Never overwrite an existing ADS.
NTSTATUS zd_open(PFLT_FILTER filter, WCHAR *p, ULONG n, ULONG mode, ZdFile *f) {
    ULONG end=8;
    while(end<n && p[end]!=L'\\') end++;
    if(end>=n || n>32766) return STATUS_INVALID_PARAMETER;
    UNICODE_STRING volume={(USHORT)(end*2),(USHORT)(end*2),p};
    PFLT_VOLUME v;
    NTSTATUS rc=FltGetVolumeFromName(filter,&volume,&v);
    if(!NT_SUCCESS(rc)) return rc;
    rc=FltGetVolumeInstanceFromName(filter,v,NULL,&f->instance);
    FltObjectDereference(v);
    if(!NT_SUCCESS(rc)) return rc;
    UNICODE_STRING path={(USHORT)(n*2),(USHORT)(n*2),p};
    OBJECT_ATTRIBUTES oa;
    InitializeObjectAttributes(&oa,&path,OBJ_KERNEL_HANDLE|OBJ_DONT_REPARSE|((mode==3 || mode==4)?OBJ_CASE_INSENSITIVE:0),NULL,NULL);
    IO_STATUS_BLOCK ios;
    ULONG flags=FILE_OPEN_REPARSE_POINT|FILE_SYNCHRONOUS_IO_NONALERT;
    ULONG access=FILE_READ_DATA|FILE_READ_ATTRIBUTES|SYNCHRONIZE;
    // An ADS opened for delete requires delete sharing on the base handle.
    // Keep read/write sharing denied there and validate the two file IDs.
    ULONG sharing=mode==0?FILE_SHARE_DELETE:0;
    if(mode==1 || mode==3) sharing=FILE_SHARE_READ|FILE_SHARE_DELETE;
    if(mode==6) { access=FILE_READ_ATTRIBUTES|SYNCHRONIZE; sharing=FILE_SHARE_READ|FILE_SHARE_WRITE|FILE_SHARE_DELETE; }
    if(mode==1) sharing|=FILE_SHARE_WRITE;
    else if(mode!=3 && mode!=6) access|=FILE_WRITE_DATA|FILE_WRITE_ATTRIBUTES;
    if(mode==2 || mode==5) access|=DELETE;
    flags |= mode==1 ? FILE_DIRECTORY_FILE : FILE_NON_DIRECTORY_FILE;
    rc=FltCreateFileEx(filter,f->instance,&f->handle,&f->file,access,&oa,&ios,NULL,
       FILE_ATTRIBUTE_NORMAL,sharing,mode==2?FILE_CREATE:FILE_OPEN,flags,NULL,0,0);
    if(!NT_SUCCESS(rc)) FltObjectDereference(f->instance);
    return rc;
}
NTSTATUS zd_rw(ZdFile *f, BOOLEAN write, LONGLONG at, void *buf, ULONG n) {
    LARGE_INTEGER pos; pos.QuadPart=at;
    ULONG done=0;
    NTSTATUS rc=write ? FltWriteFile(f->instance,f->file,&pos,n,buf,0,&done,NULL,NULL)
                      : FltReadFile(f->instance,f->file,&pos,n,buf,0,&done,NULL,NULL);
    return NT_SUCCESS(rc) && done!=n ? STATUS_DATA_ERROR : rc;
}
NTSTATUS zd_dir(ZdFile *f, void *buf, ULONG n, ULONG *used) {
    return FltQueryDirectoryFile(f->instance,f->file,buf,n,FileDirectoryInformation,FALSE,NULL,FALSE,used);
}
NTSTATUS zd_flush(ZdFile *f) { return FltFlushBuffers(f->instance,f->file); }
NTSTATUS zd_discard(ZdFile *f) {
    FILE_DISPOSITION_INFORMATION d={TRUE};
    return FltSetInformationFile(f->instance,f->file,&d,sizeof d,FileDispositionInformation);
}
NTSTATUS zd_stamp(ZdFile *f, ZdInfo *old) {
    FILE_BASIC_INFORMATION b={0};
    b.LastAccessTime.QuadPart=old->access; b.LastWriteTime.QuadPart=old->write;
    return FltSetInformationFile(f->instance,f->file,&b,sizeof b,FileBasicInformation);
}
NTSTATUS zd_uuid(UCHAR *dst) {
    UUID id;
    NTSTATUS rc=ExUuidCreate(&id);
    if(!NT_SUCCESS(rc)) return rc;
    RtlCopyMemory(dst,&id,16);
    rc=ExUuidCreate(&id);
    if(!NT_SUCCESS(rc)) return rc;
    RtlCopyMemory(dst+16,&id,16);
    return STATUS_SUCCESS;
}
BOOLEAN zd_prefix(WCHAR *a,ULONG n,WCHAR *b) {
    UNICODE_STRING first={(USHORT)(n*2),(USHORT)(n*2),a};
    UNICODE_STRING second={(USHORT)(n*2),(USHORT)(n*2),b};
    return RtlEqualUnicodeString(&first,&second,TRUE);
}
ULONGLONG zd_ticks(void) { ULONGLONG q; return KeQueryInterruptTimePrecise(&q); }

// The section is created by the driver, and exists independently of clients.
// Grant only the configuring account read access. Never map a supplied handle.
static HANDLE section;
static PVOID view;
static EX_PUSH_LOCK sectionLock;
PACCESS_TOKEN zd_subject(void) { return PsReferencePrimaryToken(PsGetCurrentProcess()); }
void zd_release_subject(PACCESS_TOKEN token) { PsDereferencePrimaryToken(token); }
NTSTATUS zd_section(PACCESS_TOKEN token,ULONG *stage) {
    NTSTATUS rc=STATUS_SUCCESS;
    KeEnterCriticalRegion();
    ExAcquirePushLockExclusive(&sectionLock);
    if(!section) {
        UNICODE_STRING name=RTL_CONSTANT_STRING(L"\\BaseNamedObjects\\ZstdDrive.Stats.03");
        PTOKEN_USER user=NULL;
        *stage=1;
        rc=SeQueryInformationToken(token,TokenUser,(PVOID*)&user);
        if(NT_SUCCESS(rc)) {
            *stage=2;
            SECURITY_DESCRIPTOR sd;
            ULONG aclspace[64];
            PACL acl=(PACL)aclspace;
            rc=RtlCreateSecurityDescriptor(&sd,SECURITY_DESCRIPTOR_REVISION);
            if(NT_SUCCESS(rc)) rc=RtlCreateAcl(acl,sizeof aclspace,ACL_REVISION);
            if(NT_SUCCESS(rc)) rc=RtlAddAccessAllowedAce(acl,ACL_REVISION,SECTION_MAP_READ|SECTION_QUERY,user->User.Sid);
            if(NT_SUCCESS(rc)) rc=RtlSetDaclSecurityDescriptor(&sd,TRUE,acl,FALSE);
            ExFreePool(user);
            OBJECT_ATTRIBUTES oa;
            InitializeObjectAttributes(&oa,&name,OBJ_KERNEL_HANDLE,NULL,&sd);
            LARGE_INTEGER size; size.QuadPart=PAGE_SIZE;
            if(NT_SUCCESS(rc)) {
                *stage=3;
                rc=ZwCreateSection(&section,SECTION_ALL_ACCESS,&oa,&size,PAGE_READWRITE,SEC_COMMIT,NULL);
            }
            if(NT_SUCCESS(rc)) {
                PVOID object;
                *stage=4;
                rc=ObReferenceObjectByHandle(section,SECTION_MAP_WRITE,NULL,KernelMode,&object,NULL);
                if(NT_SUCCESS(rc)) {
                    *stage=5;
                    SIZE_T length=PAGE_SIZE;
                    rc=MmMapViewInSystemSpace(object,&view,&length);
                    ObDereferenceObject(object);
                }
                if(!NT_SUCCESS(rc)) { ZwClose(section); section=NULL; }
            }
        }
    }
    ExReleasePushLockExclusive(&sectionLock);
    KeLeaveCriticalRegion();
    return rc;
}
void zd_publish(void *stats, ULONG n) {
    KeEnterCriticalRegion();
    ExAcquirePushLockExclusive(&sectionLock);
    if(view && n<=PAGE_SIZE-8) {
        InterlockedIncrement64((LONG64*)view);
        RtlCopyMemory((UCHAR*)view+8,stats,n);
        InterlockedIncrement64((LONG64*)view);
    }
    ExReleasePushLockExclusive(&sectionLock);
    KeLeaveCriticalRegion();
}
ULONGLONG zd_now(void) {
    LARGE_INTEGER t;
    KeQuerySystemTimePrecise(&t);
    return (t.QuadPart-116444736000000000LL)/10000;
}

// Dedicated PASSIVE_LEVEL lanes. A synchronous caller waits in KernelMode
// with its stack resident until its request is complete.
typedef void (*Work)(void*);
typedef struct { HANDLE thread; KEVENT wake, done; EX_PUSH_LOCK gate; Work fn; void *arg; } Lane;
static Lane lanes[6];
static volatile LONG stopping;
static EX_RUNDOWN_REF rundown;
static PVOID volatile command;
BOOLEAN zd_enter(void){return ExAcquireRundownProtection(&rundown);}
void zd_leave(void){ExReleaseRundownProtection(&rundown);}
void zd_shutdown(void){ExWaitForRundownProtectionRelease(&rundown);}
extern void zd_command(void*);
void zd_submit(void *arg){
    Lane *l=&lanes[4];
    KeEnterCriticalRegion();
    ExAcquirePushLockExclusive(&l->gate);
    InterlockedExchangePointer(&command,arg);
    KeSetEvent(&l->wake,IO_NO_INCREMENT,FALSE);
    KeWaitForSingleObject(&l->done,Executive,KernelMode,FALSE,NULL);
    ExReleasePushLockExclusive(&l->gate);
    KeLeaveCriticalRegion();
}
extern void zd_snapshot(void);
extern void zd_background(void);
static void thread(void *arg) {
    Lane *l=arg;
    // Leave the thread's initial APC state intact through PsTerminateSystemThread.
    // Only leave critical regions explicitly entered by our own lock helpers.
    LARGE_INTEGER delay;
    delay.QuadPart=l==&lanes[5]?-10000000LL:-2500000LL;
    for(;;) {
        NTSTATUS rc=KeWaitForSingleObject(&l->wake,Executive,KernelMode,FALSE,l>=&lanes[4]?&delay:NULL);
        if(stopping) break;
        if(l==&lanes[5]) zd_snapshot();
        else if(l==&lanes[4]){
            void *cmd=InterlockedExchangePointer(&command,NULL);
            if(cmd){
                zd_command(cmd);
                KeSetEvent(&l->done,IO_NO_INCREMENT,FALSE);
            }
            zd_background();
        }
        else if(rc==STATUS_SUCCESS) {
            l->fn(l->arg);
            KeSetEvent(&l->done,IO_NO_INCREMENT,FALSE);
        }
    }
    PsTerminateSystemThread(STATUS_SUCCESS);
}
void zd_wake(void) { KeSetEvent(&lanes[4].wake,IO_NO_INCREMENT,FALSE); }
void zd_call(ULONG index,Work fn,void *arg) {
    Lane *l=&lanes[index%4];
    KeEnterCriticalRegion();
    ExAcquirePushLockExclusive(&l->gate);
    l->arg=arg; l->fn=fn;
    KeSetEvent(&l->wake,IO_NO_INCREMENT,FALSE);
    KeWaitForSingleObject(&l->done,Executive,KernelMode,FALSE,NULL);
    ExReleasePushLockExclusive(&l->gate);
    KeLeaveCriticalRegion();
}
void zd_stop(void) {
    InterlockedExchange(&stopping,1);
    for(ULONG i=0;i<6;i++) if(lanes[i].thread) KeSetEvent(&lanes[i].wake,IO_NO_INCREMENT,FALSE);
    for(ULONG i=0;i<6;i++) if(lanes[i].thread) {
        ZwWaitForSingleObject(lanes[i].thread,FALSE,NULL);
        ZwClose(lanes[i].thread);
        lanes[i].thread=NULL;
    }
    if(view) { MmUnmapViewInSystemSpace(view); view=NULL; }
    if(section) { ZwClose(section); section=NULL; }
}
NTSTATUS zd_start(void) {
    ExInitializeRundownProtection(&rundown);
    for(ULONG i=0;i<6;i++) {
        Lane *l=&lanes[i];
        KeInitializeEvent(&l->wake,SynchronizationEvent,FALSE);
        KeInitializeEvent(&l->done,SynchronizationEvent,FALSE);
        OBJECT_ATTRIBUTES oa;
        InitializeObjectAttributes(&oa,NULL,OBJ_KERNEL_HANDLE,NULL,NULL);
        NTSTATUS rc=PsCreateSystemThread(&l->thread,SYNCHRONIZE,&oa,NULL,NULL,thread,l);
        if(!NT_SUCCESS(rc)) { zd_stop(); return rc; }
    }
    return STATUS_SUCCESS;
}
BOOLEAN zd_stopping(void) { return (BOOLEAN)stopping; }


typedef struct { WORK_QUEUE_ITEM item; KEVENT done; Work fn; void *arg; } ZdBatch;
static void process(void *ctx) {
    ZdBatch *b=ctx;
    b->fn(b->arg);
    KeSetEvent(&b->done,IO_NO_INCREMENT,FALSE);
}
// The scanner alone submits independent CPU work. No filesystem operation
// or waiting for another work item occurs on the system work queue.
void zd_parallel(Work fn,void *arg,SIZE_T stride,ULONG n) {
    ZdBatch *b=NULL;
    if(n>1 && n<=32) b=ExAllocatePool2(POOL_FLAG_NON_PAGED,(n-1)*sizeof(ZdBatch),'pZdZ');
    if(!b) { for(ULONG i=0;i<n;i++) fn((UCHAR*)arg+i*stride); return; }
    for(ULONG i=0;i<n-1;i++) {
        b[i].fn=fn; b[i].arg=(UCHAR*)arg+i*stride;
        KeInitializeEvent(&b[i].done,SynchronizationEvent,FALSE);
        ExInitializeWorkItem(&b[i].item,process,&b[i]);
        ExQueueWorkItem(&b[i].item,DelayedWorkQueue);
    }
    fn((UCHAR*)arg+(n-1)*stride);
    for(ULONG i=0;i<n-1;i++) KeWaitForSingleObject(&b[i].done,Executive,KernelMode,FALSE,NULL);
    ExFreePoolWithTag(b,'pZdZ');
}
