/* Guest-only regression cases in the upstream user-mode client. */
#include <winfsp/winfsp.h>
#include <tlib/testsuite.h>
#include <strsafe.h>
#include "memfs.h"
#include "winfsp-tests.h"

NTSYSAPI NTSTATUS NTAPI NtSetEaFile(HANDLE, PIO_STATUS_BLOCK, PVOID, ULONG);
NTSYSAPI NTSTATUS NTAPI NtQueryInformationFile(HANDLE, PIO_STATUS_BLOCK, PVOID,
    ULONG, FILE_INFORMATION_CLASS);

static void with_volume(void (*test)(PWSTR))
{
    ASSERT(!!WinFspDiskTests != !!WinFspNetTests);
    void *fs = memfs_start_ex(WinFspDiskTests ? MemfsDisk : MemfsNet, 1000);
    WCHAR path[MAX_PATH];
    ASSERT(SUCCEEDED(StringCchPrintfW(path, MAX_PATH, L"%s%s\\extra",
        WinFspDiskTests ? L"\\\\?\\GLOBALROOT" : L"",
        WinFspDiskTests ? memfs_volumename(fs) : L"\\\\memfs\\share")));
    test(path);
    ASSERT(DeleteFileW(path));
    memfs_stop(fs);
}

static void lx_metadata(PWSTR path)
{
    HANDLE file = CreateFileW(path, GENERIC_READ | GENERIC_WRITE, 0, 0,
        CREATE_NEW, FILE_ATTRIBUTE_NORMAL, 0);
    ASSERT(file != INVALID_HANDLE_VALUE);
    const char *names[] = { "$LXUID", "$LXGID", "$LXMOD", "$LXDEV" };
    const ULONG values[] = { 1001, 1002, 0100640, 29, 17 };
    ULONG store[24] = {0};
    ULONG length = 0;
    for (int i = 0; i < 4; i++)
    {
        FILE_FULL_EA_INFORMATION *ea = (void *)((BYTE *)store + length);
        ea->EaNameLength = 6;
        ea->EaValueLength = i == 3 ? 8 : 4;
        memcpy(ea->EaName, names[i], 7);
        memcpy(ea->EaName + 7, values + i, ea->EaValueLength);
        ea->NextEntryOffset = i == 3 ? 0 : 20;
        length += i == 3 ? 23 : 20;
    }
    IO_STATUS_BLOCK io;
    ASSERT(0 == NtSetEaFile(file, &io, store, length));
    for (int pass = 0; pass < 2; pass++)
    {
        struct {
            LARGE_INTEGER times_and_sizes[7];
            ULONG attr, tag, links, access, flags, uid, gid, mode, major, minor;
        } stat = {0};
        ASSERT(0 == NtQueryInformationFile(file, &io, &stat, sizeof stat, (FILE_INFORMATION_CLASS)70));
        ASSERT(io.Information == sizeof stat && stat.links == 1);
        ASSERT((stat.flags & 15) == 15);
        ASSERT(stat.uid == values[0] && stat.gid == values[1] && stat.mode == values[2]);
        ASSERT(stat.major == values[4] && stat.minor == values[3]);
    }
    ASSERT(CloseHandle(file));
}

static DWORD WINAPI reopen(PVOID path)
{
    HANDLE file = CreateFileW(path, GENERIC_READ | GENERIC_WRITE, 0, 0,
        OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, 0);
    if (file == INVALID_HANDLE_VALUE)
        return GetLastError();
    return CloseHandle(file) ? 0 : GetLastError();
}

static void batch_share(PWSTR path)
{
    /* A conflicting open should retry after the batch holder closes. */
    HANDLE holder = CreateFileW(path, GENERIC_READ | GENERIC_WRITE, 0, 0,
        CREATE_NEW, FILE_FLAG_OVERLAPPED, 0);
    ASSERT(holder != INVALID_HANDLE_VALUE);
    OVERLAPPED ol = {0};
    ol.hEvent = CreateEventW(0, TRUE, FALSE, 0);
    ASSERT(ol.hEvent != NULL);
    DWORD bytes = 0;
    ASSERT(!DeviceIoControl(holder, FSCTL_REQUEST_BATCH_OPLOCK,
        0, 0, 0, 0, &bytes, &ol) && GetLastError() == ERROR_IO_PENDING);
    HANDLE thread = CreateThread(0, 0, reopen, path, 0, 0);
    ASSERT(thread != NULL);
    HANDLE wait[] = {ol.hEvent, thread};
    DWORD first = WaitForMultipleObjects(2, wait, FALSE, 10000);
    if (first != WAIT_OBJECT_0)
        CancelIoEx(holder, &ol);
    BOOL broken = GetOverlappedResult(holder, &ol, &bytes, TRUE);
    ASSERT(CloseHandle(holder));
    ASSERT(WaitForSingleObject(thread, 10000) == WAIT_OBJECT_0);
    DWORD code;
    ASSERT(GetExitCodeThread(thread, &code));
    ASSERT(CloseHandle(thread));
    ASSERT(CloseHandle(ol.hEvent));
    ASSERT(first == WAIT_OBJECT_0 && broken && code == 0);
}

void lx_metadata_test(void) { with_volume(lx_metadata); }
void batch_share_test(void) { with_volume(batch_share); }
void extra_tests(void)
{
    TEST_OPT(lx_metadata_test);
    TEST_OPT(batch_share_test);
}
