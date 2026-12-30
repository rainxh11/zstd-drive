/* Test harness only. Compile against the installed WinFsp sample. */
#define wmain sample_entry
#include <passthrough.c>
#undef wmain
#include <stdio.h>

int wmain(int argc, wchar_t **argv)
{
    PTFS *fs = NULL;
    WCHAR mapping[1024];
    if (argc != 4 || wcslen(argv[2]) != 2 || argv[2][1] != L':' ||
        QueryDosDeviceW(argv[2], mapping, 1024) || GetLastError() != ERROR_FILE_NOT_FOUND ||
        !NT_SUCCESS(FspLoad(NULL)))
        return 1;
    if (!NT_SUCCESS(PtfsCreate(argv[1], NULL, argv[2], 0, &fs)))
        return 2;
    if (!NT_SUCCESS(FspFileSystemStartDispatcher(fs->FileSystem, 0))) {
        PtfsDelete(fs);
        return 3;
    }
    wprintf(L"%s %lu\n", argv[3], GetCurrentProcessId());
    fflush(stdout);
    (void)getchar();
    FspFileSystemStopDispatcher(fs->FileSystem);
    PtfsDelete(fs);
    return 0;
}
