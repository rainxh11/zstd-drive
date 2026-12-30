/* Give the installed sample a synchronous lifetime owned by the test parent. */
#include <memfs.h>
#include <stdio.h>

int wmain(int argc, wchar_t **argv)
{
    MEMFS *fs = 0;
    WCHAR target[2048];
    if (argc != 4 || wcslen(argv[1]) != 2 || argv[1][1] != L':' ||
        QueryDosDeviceW(argv[1], target, 2048) || GetLastError() != ERROR_FILE_NOT_FOUND ||
        !NT_SUCCESS(FspLoad(NULL)))
        return 1;
    if (!NT_SUCCESS(MemfsCreate(MemfsCaseInsensitive, 0, 64, 1024 * 1024, 0, argv[2], &fs)))
        return 2;
#ifdef PROBE_MOUNTDEV
    GUID guid = {0};
    if (!NT_SUCCESS(FspFsctlMakeMountdev(MemfsFileSystem(fs)->VolumeHandle, FALSE, &guid))) {
        MemfsDelete(fs);
        return 4;
    }
#endif
    if (!NT_SUCCESS(FspFileSystemSetMountPoint(MemfsFileSystem(fs), argv[1])) ||
        !NT_SUCCESS(MemfsStart(fs))) {
        MemfsDelete(fs);
        return 3;
    }
    wprintf(L"%s %lu\n", argv[3], GetCurrentProcessId());
    fflush(stdout);
    (void)getchar();
    MemfsStop(fs);
    MemfsDelete(fs);
    return 0;
}
