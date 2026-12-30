if (!('ZDriveCounters' -as [type])){
Add-Type -TypeDefinition @"
using System;
using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.IO;
using Microsoft.Win32.SafeHandles;
public static class ZDriveCounters {
    [StructLayout(LayoutKind.Sequential)]
    struct Counters {
        public ulong reads,writes,other,readBytes,writeBytes,otherBytes;
    }
    [DllImport("kernel32.dll",SetLastError=true)]
    static extern bool GetProcessIoCounters(IntPtr h,out Counters counters);
    public static ulong WriteBytes(Process process){
        Counters c;
        if(!GetProcessIoCounters(process.Handle,out c))throw new Win32Exception();
        return c.writeBytes;
    }
    [StructLayout(LayoutKind.Sequential)]
    struct Standard {public long allocated,eof; public uint links; public byte pending,directory;}
    [DllImport("kernel32.dll",SetLastError=true)]
    static extern bool GetFileInformationByHandleEx(SafeFileHandle h,int kind,out Standard info,int size);
    public static long Allocated(string path){
        using(var h=File.OpenHandle(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite|FileShare.Delete)){
            Standard info;
            if(!GetFileInformationByHandleEx(h,1,out info,Marshal.SizeOf<Standard>()))throw new Win32Exception();
            return info.allocated;
        }
    }
}
"@
}
