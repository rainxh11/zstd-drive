/* User-mode reference only. Use MSVC's actual bit fields and union layout. */
static void operations(void)
{
    __declspec(align(16)) UCHAR storage[256];
    FSP_FSCTL_TRANSACT_REQ *r = (PVOID)storage;
    for (unsigned k = 1; k < FspFsctlTransactKindCount; k++) {
        if (k == FspFsctlTransactReadKind || k == FspFsctlTransactWriteKind ||
            k == FspFsctlTransactFileSystemControlKind || k == FspFsctlTransactDeviceControlKind ||
            k == FspFsctlTransactShutdownKind || k == FspFsctlTransactLockControlKind)
            continue;
        RtlZeroMemory(storage, sizeof storage);
        r->Kind = k;
        r->Hint = 0x123456789abcdef0;
        r->Size = sizeof *r;
        if (k != FspFsctlTransactCreateKind && k != FspFsctlTransactQueryVolumeInformationKind &&
            k != FspFsctlTransactSetVolumeInformationKind) {
            r->Req.Close.UserContext = 0x1122334455667788;
            r->Req.Close.UserContext2 = 0x9988776655443322;
        }
        switch (k) {
        case FspFsctlTransactCreateKind:
            r->Req.Create.CreateOptions = 0x3020100;
            r->Req.Create.FileAttributes = 22;
            r->Req.Create.AllocationSize = 0x100000010;
            r->Req.Create.AccessToken = 0x100000020;
            r->Req.Create.DesiredAccess = 33;
            r->Req.Create.GrantedAccess = 44;
            r->Req.Create.ShareAccess = 5;
            r->Req.Create.UserMode = r->Req.Create.EaIsReparsePoint = 1;
            r->Req.Create.NamedStream = 2;
            r->Req.Create.SecurityDescriptor.Offset = 8;
            r->Req.Create.SecurityDescriptor.Size = 4;
            r->Req.Create.Ea.Offset = 16;
            r->Req.Create.Ea.Size = 3;
            r->FileName.Size = 8;
            RtlCopyMemory(r->Buffer, L"a:b", 8);
            RtlCopyMemory(r->Buffer + 8, "abcd", 4);
            RtlCopyMemory(r->Buffer + 16, "xyz", 3);
            r->Size += 19;
            break;
        case FspFsctlTransactOverwriteKind:
            r->Req.Overwrite.FileAttributes = 13;
            r->Req.Overwrite.AllocationSize = 0x800000000;
            r->Req.Overwrite.Supersede = 1;
            r->Req.Overwrite.Ea.Size = 3;
            RtlCopyMemory(r->Buffer, "xyz", 3);
            r->Size += 3;
            break;
        case FspFsctlTransactCleanupKind:
            r->Req.Cleanup.Delete = r->Req.Cleanup.SetChangeTime = 1;
            r->FileName.Size = 4;
            RtlCopyMemory(r->Buffer, L"x", 4);
            r->Size += 4;
            break;
        case FspFsctlTransactSetInformationKind:
            r->Req.SetInformation.FileInformationClass = FileRenameInformationEx;
            r->Req.SetInformation.Info.RenameEx.NewFileName.Size = 4;
            r->Req.SetInformation.Info.RenameEx.AccessToken = 0x200000001;
            r->Req.SetInformation.Info.RenameEx.Flags = 3;
            RtlCopyMemory(r->Buffer, L"x", 4);
            r->Size += 4;
            break;
        case FspFsctlTransactSetEaKind:
            r->Req.SetEa.Ea.Size = 3;
            RtlCopyMemory(r->Buffer, "xyz", 3);
            r->Size += 3;
            break;
        case FspFsctlTransactSetVolumeInformationKind:
            r->Req.SetVolumeInformation.FsInformationClass = FileFsLabelInformation;
            r->Req.SetVolumeInformation.Info.Label.VolumeLabel.Size = 4;
            RtlCopyMemory(r->Buffer, L"x", 4);
            r->Size += 4;
            break;
        case FspFsctlTransactQueryDirectoryKind:
            r->Req.QueryDirectory.Address = 0x100000020;
            r->Req.QueryDirectory.Length = 65536;
            r->Req.QueryDirectory.Pattern.Size = 4;
            r->Req.QueryDirectory.Marker.Offset = 4;
            r->Req.QueryDirectory.Marker.Size = 4;
            r->Req.QueryDirectory.CaseSensitive = 1;
            r->Req.QueryDirectory.PatternIsFileName = 1;
            RtlCopyMemory(r->Buffer, L"x\0y", 8);
            r->Size += 8;
            break;
        case FspFsctlTransactSetSecurityKind:
            r->Req.SetSecurity.SecurityInformation = 5;
            r->Req.SetSecurity.SecurityDescriptor.Size = 4;
            RtlCopyMemory(r->Buffer, "abcd", 4);
            r->Size += 4;
            break;
        }
        emit(r,r->Size);
    }
}
