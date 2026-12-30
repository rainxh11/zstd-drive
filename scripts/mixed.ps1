param($Drive='Z:',$Bin="$PSScriptRoot\..\target\debug",[int]$Seed=231)
. "$PSScriptRoot\fixture.ps1" -Drive $Drive -Bin $Bin
Assert-HostPath $path 1GB
Add-Type -TypeDefinition @"
using System;
using System.IO;
using System.Diagnostics;
using System.Linq;
using System.Threading;
using System.Threading.Tasks;
using System.IO.Compression;
public static class MixedIo {
    public static void Generate(string root,int seed){
        byte[] b=new byte[4<<20];
        for(int i=0;i<b.Length;i++) b[i]=(byte)(32+i%95);
        File.WriteAllBytes(Path.Combine(root,"text"),b);
        new Random(seed).NextBytes(b);
        File.WriteAllBytes(Path.Combine(root,"random"),b);
        for(int i=0;i<b.Length;i+=2){
            int x=(i/2)%1024-512, y=(i/2048)%1024-512;
            int value=(x*x+y*y<160000 ? 1600+x/2+y/3+(b[i]&31) : 0);
            b[i]=(byte)value;
            b[i+1]=(byte)(value>>8);
        }
        File.WriteAllBytes(Path.Combine(root,"image"),b);
        using(var f=File.Create(Path.Combine(root,"archive")))
        using(var stream=new GZipStream(f,CompressionLevel.Fastest)) stream.Write(b);
    }
    public static async Task<long[]> Run(string root,string reference,int seed) {
        using(var stop=new CancellationTokenSource()){
            string stable=Path.Combine(root,"text");
            var expected=File.ReadAllBytes(Path.Combine(reference,"text"));
            var started=new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
            var reader=Task.Run(async ()=>{
                var buffer=new byte[4096];
                int reads=0;
                long worst=0;
                using(var file=File.OpenHandle(stable,FileMode.Open,FileAccess.Read,FileShare.ReadWrite,FileOptions.Asynchronous)){
                    try {
                        while(true){
                            var t=Stopwatch.StartNew();
                            int offset=(reads*7919)&0x3fefff;
                            int n=await RandomAccess.ReadAsync(file,buffer,offset,stop.Token);
                            if(n!=buffer.Length || !buffer.AsSpan().SequenceEqual(expected.AsSpan(offset,n)))throw new IOException("range mismatch");
                            if(!Directory.EnumerateFiles(root).Contains(stable)) throw new IOException("entry missing");
                            worst=Math.Max(worst,t.ElapsedMilliseconds);
                            reads++;
                            started.TrySetResult(true);
                            await Task.Delay(2,stop.Token);
                        }
                    }catch(OperationCanceledException) when(stop.IsCancellationRequested) {}
                }
                return new long[]{reads,worst};
            });
            try{
                await started.Task.WaitAsync(TimeSpan.FromSeconds(10));
                string work=Path.Combine(root,"random");
                File.Copy(Path.Combine(reference,"random"),work);
                var model=File.ReadAllBytes(Path.Combine(reference,"random"));
                var rng=new Random(seed);
                using(var f=File.OpenHandle(work,FileMode.Open,FileAccess.ReadWrite,FileShare.ReadWrite,FileOptions.Asynchronous|FileOptions.WriteThrough)){
                    foreach(int depth in new[]{1,8}){
                        for(int batch=0;batch<8;batch++){
                            Task[] writes=new Task[depth];
                            for(int j=0;j<depth;j++){
                                int offset=(j*128+rng.Next(128))*4096;
                                byte[] patch=new byte[4096];
                                rng.NextBytes(patch);
                                patch.CopyTo(model,offset);
                                writes[j]=RandomAccess.WriteAsync(f,patch,offset).AsTask();
                            }
                            await Task.WhenAll(writes);
                            RandomAccess.FlushToDisk(f);
                        }
                    }
                }
                File.WriteAllBytes(Path.Combine(reference,"random"),model);
                if(!model.SequenceEqual(File.ReadAllBytes(work)))throw new IOException("random write mismatch");
            }finally{stop.Cancel();}
            return await reader.WaitAsync(TimeSpan.FromSeconds(10));
        }
    }
}
"@
$reference="$evidence\reference"
$null=New-Item -ItemType Directory $reference
[MixedIo]::Generate($reference,$Seed)
function Test-Mixed($dest){
    foreach($file in Get-ChildItem -LiteralPath $reference -File){
        if((Get-FileHash $file.FullName).Hash -ne (Get-FileHash "$dest\$($file.Name)").Hash){throw 'mixed hash mismatch'}
    }
}
try{
    Start-Fixture
    $dir="$Drive\mixed"
    $null=New-Item -ItemType Directory $dir
    foreach($file in 'text','image','archive'){
        $null=Assert-Volume
        [IO.File]::Copy("$reference\$file","$dir\$file")
    }
    $null=Assert-Volume
    $result=[MixedIo]::Run($dir,$reference,$Seed).WaitAsync([timespan]::FromSeconds(60)).GetAwaiter().GetResult()
    if($result[0] -lt 2){throw 'no concurrent read coverage'}
    [pscustomobject]@{reads=$result[0];max_ms=$result[1];seed=$Seed;stats=Assert-Volume}|ConvertTo-Json -Depth 5|Tee-Object "$evidence\mixed.json"
    Test-Mixed $dir
    Stop-Fixture
    Start-Fixture
    Test-Mixed $dir
    Stop-Fixture
    Invoke-DriveCli export $path "$evidence\export" | Set-Content "$evidence\manifest.jsonl"
    Test-Mixed "$evidence\export\mixed"
}finally{if($child -and !$child.HasExited){Stop-Fixture}}
