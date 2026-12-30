# Format fixture generator. Never regenerate in place for a published format.
param([Parameter(Mandatory)][string]$OutputPath)
Add-Type -TypeDefinition @"
using System.Runtime.InteropServices;
public static class OrdinalMapping {
    [DllImport("ntdll.dll")] public static extern ushort RtlUpcaseUnicodeChar(ushort value);
}
"@
$f=[IO.BinaryWriter]::new([IO.File]::Open($OutputPath,'CreateNew'))
try {
 for($i=0;$i -le 65535;$i++){ $u=[OrdinalMapping]::RtlUpcaseUnicodeChar($i); if($u -ne $i){$f.Write([uint16]$i);$f.Write($u)} }
} finally {$f.Close()}
