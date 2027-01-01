# Dot-sourced by guest-test.ps1 only on its verified scratch volume.
if($env:COMPUTERNAME -ne 'ZDRIVE-LAB' -or !$attached -or $dir -ne 'R:\selected'){throw 'Missing guest fixture'}
$null=Get-TestDisk
Add-Type -TypeDefinition @"
using System;
using System.IO;
using System.Diagnostics;
using System.Threading;
using System.Threading.Tasks;
public static class CacheTest {
    public const int B=65536;
    public static FileStream Open(string path, FileAccess mode){
        return new FileStream(path,FileMode.Open,mode,FileShare.ReadWrite,1,FileOptions.RandomAccess);
    }
    public static void Check(FileStream f,byte[] source,int offset,int length){
        var buf=new byte[length];
        f.Position=offset;
        int expected=Math.Max(0,Math.Min(length,source.Length-offset));
        int n=f.Read(buf,0,length);
        if(n!=expected)throw new Exception("Wrong count at "+offset+" got "+n+" expected "+expected);
        for(int i=0;i<n;i++) if(buf[i]!=source[offset+i])throw new Exception("Stale byte at "+(offset+i));
    }
    public static void Pages(string path,byte[] source,int[] pages){
        using(var f=Open(path,FileAccess.Read))
            foreach(int p in pages)Check(f,source,B*p+17,4096);
    }
    public static double Time(string path,byte[] source){
        using(var f=Open(path,FileAccess.Read)){
            byte[] a=new byte[4096];
            int sum=0;
            var timer=Stopwatch.StartNew();
            for(int i=0;i<1024;i++){
                f.Position=(i*23%64)*B+17;
                if(f.Read(a,0,a.Length)!=a.Length)throw new EndOfStreamException();
                sum+=a[i%4096];
            }
            timer.Stop();
            int expected=0;
            for(int i=0;i<1024;i++)expected+=source[(i*23%64)*B+17+i%4096];
            if(sum!=expected)throw new Exception("Timing trace returned stale data");
            return timer.Elapsed.TotalMilliseconds*1000/1024;
        }
    }
    // The writer changes one block repeatedly. After each Flush, the same
    // reader handle and a newly opened handle must both see the new sequence.
    public static void Mutate(string path,byte[] source){
        using(var r=Open(path,FileAccess.Read))
        using(var w=Open(path,FileAccess.ReadWrite)){
            var rng=new Random(314159);
            for(int i=0;i<60;i++){
                int n=i%5==0?B:i%5==1?B*4+57:i%5==2?1:4096;
                int p=i%5==0?3*B:i%5==1?B-37:i%5==2?B*3+93:rng.Next(source.Length-n);
                Check(r,source,p,n);
                byte[] patch=new byte[n];rng.NextBytes(patch);
                w.Position=p;w.Write(patch,0,n);w.Flush(true);
                Array.Copy(patch,0,source,p,n);
                Check(r,source,p-1,n+2);
                using(var other=Open(path,FileAccess.Read))Check(other,source,p,n);
            }
        }
    }
    public static Task Stress(string path,byte[] expected){
        return Task.Run(()=>Parallel.For(0,4,j=>{
            using(var f=Open(path,FileAccess.Read)){
                var rng=new Random(18+j);
                for(int i=0;i<1500;i++){
                    int p=rng.Next(expected.Length-4100);
                    Check(f,expected,p,4096);
                    if(i%2==0)Thread.Sleep(2);
                }
            }
        }));
    }
    public static int Race(string path,byte[] expected){
        const int at=13*B+7, length=4096;
        int generation=0, checkedReads=0, done=0;
        var readers=new Task[3];
        using(var w=Open(path,FileAccess.ReadWrite))
        using(var ready=new CountdownEvent(readers.Length)){
            var patch=new byte[length];
            w.Position=at;w.Write(patch,0,length);w.Flush(true);
            for(int j=0;j<readers.Length;j++){
                readers[j]=Task.Run(()=>{
                    using(var f=Open(path,FileAccess.Read)){
                        byte[] bytes=new byte[length];
                        ready.Signal();
                        do{
                            int a=Volatile.Read(ref generation);
                            f.Position=at;
                            if(f.Read(bytes,0,length)!=length)throw new Exception("Short race read");
                            int b=Volatile.Read(ref generation);
                            // A read overlapping a write may see either generation.
                            // Every read entirely between two writes must see the latest one.
                            if(a==b && (a&1)==0){
                                for(int k=0;k<length;k++)if(bytes[k]!=a/2)throw new Exception("Stale generation "+a);
                                Interlocked.Increment(ref checkedReads);
                            }
                            Thread.Yield();
                        }while(Volatile.Read(ref done)==0);
                    }
                });
            }
            try{
                if(!ready.Wait(10000))throw new Exception("Readers did not start");
                for(int round=1;round<=32;round++){
                    for(int k=0;k<length;k++)patch[k]=(byte)round;
                    Interlocked.Increment(ref generation);
                    w.Position=at;w.Write(patch,0,length);w.Flush(true);
                    Interlocked.Increment(ref generation);
                    Thread.Sleep(2);
                }
            }finally{Volatile.Write(ref done,1);Task.WaitAll(readers);}
            Array.Copy(patch,0,expected,at,length);
            if(checkedReads<32)throw new Exception("Insufficient concurrent reads");
        }
        return checkedReads;
    }
}
"@
function Set-TestPolicy($config){
    $json=$config|ConvertTo-Json -Depth 8 -Compress
    $temp="$PSScriptRoot\policy.tmp"
    [IO.File]::WriteAllText($temp,$json)
    [IO.File]::Replace($temp,"$PSScriptRoot\settings.json","$PSScriptRoot\previous.json")
    $null=Run-App @('--apply',$PSScriptRoot)
}
function Set-TestLimit([int]$size){
    $policy.cache_enabled=($size -gt 0)
    $policy.cache_mib=[Math]::Max($size,1)
    Set-TestPolicy $policy
    Wait-For {$s.cache.limit_mib -eq $size}
    if((Status).cache.blocks -gt $size*16){throw 'Cache exceeded limit'}
}
function Snapshot{
    $last=(Status).heartbeat
    Wait-For {$s.heartbeat -gt $last}
    $r=Status
    if($r.errors){throw "Filter reported $($r.last_error)"}
    $r
}
$policy=@{folders=@($dir);threads=4;exclude='mp4 jpeg zip';rules=@{}}
if((Status).cache.limit_mib -ne 512){throw 'Expected enabled 512 MiB default'}
$initial=Snapshot
[CacheTest]::Pages($a,$data,[int[]]@(0,15,31,0,31,15))
$hit=Snapshot
if($hit.cache.misses -ne $initial.cache.misses -or $hit.cache.hits -lt $initial.cache.hits+6){throw 'Reopen did not reuse the decoded blocks'}
Step 'Default 512 MiB. Six reopened reads hit shared driver pages without stream reads.'
Set-TestLimit 0
$beforeOff=Snapshot
$offTimes=@(1..5 | ForEach-Object {[CacheTest]::Time($a,$data)})
$off=($offTimes|Sort-Object)[2]
$afterOff=Snapshot
if($afterOff.cache.blocks -ne 0 -or $afterOff.cache.hits -ne $beforeOff.cache.hits -or $afterOff.reads -lt $beforeOff.reads+5120){throw 'Disabled cache served a hit'}
Set-TestLimit 1
[CacheTest]::Pages($a,$data,[int[]](0..15))
[CacheTest]::Pages($a,$data,[int[]]@(0,16))
$evict=Snapshot
if($evict.cache.blocks -ne 16 -or $evict.cache.evictions -le $afterOff.cache.evictions){throw 'No LRU eviction at 1 MiB'}
[CacheTest]::Pages($a,$data,[int[]]@(0,1))
$lru=Snapshot
if($lru.cache.misses -ne $evict.cache.misses+1 -or $lru.cache.hits -ne $evict.cache.hits+1){throw 'Expected page 0 hit and page 1 miss'}
Step '1 MiB cap held 16 pages. Hot page survived eviction and the cold page missed.'
Set-TestLimit 512
if((Status).cache.blocks -ne 0){throw 'Resize left old pages in cache'}
[CacheTest]::Pages($a,$data,[int[]](0..63))
$warm=Snapshot
$onTimes=@(1..5 | ForEach-Object {[CacheTest]::Time($a,$data)})
$on=($onTimes|Sort-Object)[2]
$hot=Snapshot
if($hot.cache.misses -ne $warm.cache.misses -or $hot.cache.hits -lt $warm.cache.hits+5120){throw 'Warm trace unexpectedly fetched data'}
Step "Repeated 4 KiB reads across 64 blocks. Median of five 1024-read passes. Disabled $off us/op. Enabled $on us/op. Cache misses on warm trace 0."
Step "Cache samples $(@{disabled=$offTimes;enabled=$onTimes}|ConvertTo-Json -Compress)"
$cacheFile="$dir\cache-test.dat"
$reference=[byte[]]$data.Clone()
[IO.File]::WriteAllBytes($cacheFile,$reference)
Wait-For {(Tagged $cacheFile)}
[CacheTest]::Pages($cacheFile,$reference,[int[]]@(2,3,4))
$pre=Snapshot
[CacheTest]::Mutate($cacheFile,$reference)
$post=Snapshot
if(!(Tagged $cacheFile) -or $post.cache.invalidations -le $pre.cache.invalidations){throw 'No invalidations on writes'}
[CacheTest]::Pages($a,$data,[int[]]@(2,3,4))
if((Snapshot).cache.misses -ne $post.cache.misses){throw 'Unrelated file was invalidated'}
Step '60 overwrite rounds passed on old and fresh handles, including complete pages, one byte and multi-packet patches. Unrelated file stayed hot.'
$verified=[CacheTest]::Race($cacheFile,$reference)
Step "32 writes raced three open readers. $verified reads between writes matched the committed generation."
$held=[CacheTest]::Open($cacheFile,'Read')
try{
    [CacheTest]::Check($held,$reference,100,4096)
    Set-TestLimit 0
    $writer=[CacheTest]::Open($cacheFile,'ReadWrite')
    try{
        $reference[167]=$reference[167] -bxor 255
        $writer.Position=167
        $writer.WriteByte($reference[167])
        $writer.Flush($true)
    }finally{$writer.Dispose()}
    [CacheTest]::Check($held,$reference,100,4096)
    Set-TestLimit 512
    [CacheTest]::Check($held,$reference,100,4096)
}finally{$held.Dispose()}
Step 'A reader held across disable, an uncached write and re-enable saw the updated bytes.'
$stress=[CacheTest]::Stress($cacheFile,$reference)
Set-TestLimit 1
Set-TestLimit 0
Set-TestLimit 8
Set-TestLimit 512
if(!$stress.Wait(45000)){throw 'Concurrent readers timed out'}
if([Convert]::ToBase64String([IO.File]::ReadAllBytes($cacheFile)) -cne [Convert]::ToBase64String($reference)){throw 'Final cache stress mismatch'}
Step "6000 reads on four handles across cache resize, disable and re-enable passed. $((Snapshot).cache|ConvertTo-Json -Compress)"
[IO.File]::Delete($cacheFile)
[IO.File]::WriteAllBytes($cacheFile,$data)
Wait-For {(Tagged $cacheFile)}
if((Digest $cacheFile) -ne $sha){throw 'Recreated path used old data'}
Step 'Deleted and recreated path returned only replacement data'
$second='R:\second'
$null=New-Item -ItemType Directory "$second\nested" -Force
$policy.folders=@($dir,$second)
$policy.Remove('exclude')
$policy.include='txt, *.log'
$policy.rules[$second]=@{include='json mp4'}
Set-TestPolicy $policy
Wait-For {$s.active -eq 2 -and !$s.task}
[long]$initialCount=(Snapshot).packed
foreach($name in 'g.TXT','g.log','g.mp4','g.json','noextension'){[IO.File]::WriteAllBytes("$dir\$name",$data)}
foreach($name in 'nested\yes.JSON','yes.Mp4','no.zip','no.txt'){[IO.File]::WriteAllBytes("$second\$name",$data)}
Action '"Scan"'
Wait-For {$s.active -eq 2 -and !$s.task -and $s.packed -ge ($initialCount+4)}
if(!(Tagged "$second\yes.Mp4")){throw "Folder MP4 override was not applied"}
if(!(Tagged "$dir\g.TXT") -or !(Tagged "$dir\g.log") -or (Tagged "$dir\g.mp4") -or (Tagged "$dir\g.json") -or (Tagged "$dir\noextension")){throw 'Global include/exclude mismatch'}
if(!(Tagged "$second\nested\yes.JSON") -or (Tagged "$second\no.zip") -or (Tagged "$second\no.txt")){throw 'Folder override mismatch'}
$policy.rules[$second]=@{exclude='json zip'}
Set-TestPolicy $policy
Wait-For {(Tagged "$second\no.txt") -and !$s.task -and $s.packed -ge ($initialCount+5)}
[IO.File]::WriteAllBytes("$second\live.mp4",$data)
[IO.File]::WriteAllBytes("$second\skip.json",$data)
Wait-For {(Tagged "$second\live.mp4") -and $s.packed -ge ($initialCount+6)}
$null=Snapshot
if((Tagged "$second\skip.json") -or (Digest "$second\nested\yes.JSON") -ne $sha){throw 'Folder exclusion or tagged read failed'}
$policy.rules.Remove($second)
Set-TestPolicy $policy
[IO.File]::WriteAllBytes("$second\inherited.log",$data)
Wait-For {(Tagged "$second\inherited.log") -and !$s.task}
[IO.File]::WriteAllBytes("$second\inherited.mp4",$data)
Action '"Scan"'
Wait-For {!$s.task}
$null=Snapshot
if(Tagged "$second\inherited.mp4"){throw 'Folder did not return to the global compress-only rule'}
Action '{"Restore":"R:\\second"}'
Wait-For {$s.active -eq 1 -and !$s.task}
if((Tagged "$second\live.mp4") -or (Digest "$second\live.mp4") -ne $sha){throw 'Restore ignored excluded files'}
$policy.folders=@($dir);$policy.rules=@{};$policy.Remove('include');$policy.exclude='mp4 jpeg zip'
Set-TestPolicy $policy
Wait-For {(Tagged "$dir\g.json") -and !$s.task}
Step 'Exclusive global and folder rules, inheritance, recursive scan, close notifications and explicit restore passed.'
