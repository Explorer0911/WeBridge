"""E2 isolated native launcher tests; no production app/config/registry access."""
import concurrent.futures
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import zipfile

ROOT=Path(__file__).resolve().parents[2]
CSC=Path(os.environ["WINDIR"])/"Microsoft.NET/Framework64/v4.0.30319/csc.exe"
SOURCE=Path(__file__).with_name("Launcher.cs")
FIXTURE=r'''
using System;
using System.IO;
using System.Reflection;
using System.Threading;
internal static class Program {
    static void Main(string[] args) {
        string report=Environment.GetEnvironmentVariable("E2_FIXTURE_REPORT");
        File.WriteAllLines(report, new [] {
            String.Join(" ",args),
            Environment.GetEnvironmentVariable("WEBRIDGE_PORTABLE_LAUNCHER"),
            Assembly.GetExecutingAssembly().Location
        });
        string hold=Environment.GetEnvironmentVariable("E2_FIXTURE_HOLD");
        if (!String.IsNullOrEmpty(hold)) {
            DateTime end=DateTime.UtcNow.AddSeconds(40);
            while (!File.Exists(hold) && DateTime.UtcNow<end) Thread.Sleep(50);
        }
    }
}
'''

def compile_fixture(base):
    src=base/"Fixture.cs"
    src.write_text(FIXTURE,encoding="utf-8")
    exe=base/"fixture.exe"
    subprocess.run([str(CSC),"/nologo","/target:exe","/platform:x64",f"/out:{exe}",str(src)],check=True)
    return exe.read_bytes()

def pack(base, name, fixture):
    folder=base/name
    folder.mkdir()
    archive=folder/"payload.zip"
    entries={"WeBridge.exe":fixture,"runtime/fixture.txt":("fixture-"+name).encode()}
    with zipfile.ZipFile(archive,"w",zipfile.ZIP_DEFLATED) as payload:
        for path,content in entries.items(): payload.writestr(path,content)
    manifest=folder/"payload.sha256"
    manifest.write_text("".join(f"{hashlib.sha256(content).hexdigest().upper()}\t{len(content)}\t{path}\n" for path,content in entries.items()),encoding="utf-8")
    exe=folder/"WeBridge.exe"
    subprocess.run([str(CSC),"/nologo","/target:winexe","/platform:x64","/optimize+","/define:PORTABLE_TEST",
                    "/reference:System.IO.Compression.dll","/reference:System.IO.Compression.FileSystem.dll","/reference:System.Windows.Forms.dll",
                    f"/resource:{archive},payload.zip",f"/resource:{manifest},payload.sha256",f"/out:{exe}",str(SOURCE)],check=True)
    return exe,hashlib.sha256(archive.read_bytes()).hexdigest().upper(),entries

def main():
    with tempfile.TemporaryDirectory(prefix="webridge-e2-launcher-") as temp:
        base=Path(temp)
        cache=base/"cache"
        fixture=compile_fixture(base)
        packages={n:pack(base,n,fixture) for n in ("A","B","C","D")}
        reports=0
        def invoke(name, arg=None, hold=None, expected=0):
            nonlocal reports
            exe,tag,entries=packages[name]
            reports+=1
            report=base/("report-"+str(reports)+".txt")
            env=os.environ.copy()
            env.update(WEBRIDGE_TEST_CACHE=str(cache),E2_FIXTURE_REPORT=str(report))
            env.pop("E2_FIXTURE_HOLD",None)
            if hold:env["E2_FIXTURE_HOLD"]=str(hold)
            start=time.monotonic()
            result=subprocess.run([str(exe)]+([arg] if arg else []),env=env,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,timeout=25)
            assert result.returncode==expected,(name,arg,result.returncode)
            if expected==0 and arg!="--verify":
                deadline=time.monotonic()+4
                while not report.exists() and time.monotonic()<deadline:time.sleep(.05)
                assert report.exists(),"payload did not start"
                lines=report.read_text(encoding="utf-8-sig").splitlines()
                assert lines==["--background" if arg=="--background" else "",str(exe),str(cache/tag/"WeBridge.exe")],lines
                if hold is None: time.sleep(.15)
            return round((time.monotonic()-start)*1000,2)
        def assert_files(name):
            _,tag,entries=packages[name]
            for path,content in entries.items():assert (cache/tag/path).read_bytes()==content
        a=packages["A"][1]
        with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
            assert all(v>=0 for v in pool.map(lambda _:invoke("A","--verify"),range(2)))
        assert_files("A")
        corrupt=cache/a/"runtime/fixture.txt"
        original=corrupt.read_bytes()
        corrupt.write_bytes(b"x"*len(original))
        invoke("A","--verify",expected=1)
        assert corrupt.read_bytes()!=original
        repair_ms=invoke("A")
        assert_files("A")
        corrupt.unlink()
        invoke("A","--background")
        assert_files("A")
        extra=cache/a/"unexpected.dll"
        extra.write_bytes(b"fixture")
        invoke("A")
        assert not extra.exists()
        hold=base/"release-hold"
        invoke("A",hold=hold)
        try:
            corrupt.write_bytes(b"x"*len(original))
            # Active version cannot be destructively repaired.
            invoke("A","--background",expected=1)
            assert corrupt.read_bytes()!=original
            corrupt.write_bytes(original)
            for name in ("B","C","D"):
                time.sleep(.12)
                invoke(name)
                assert_files(name)
            assert (cache/a).is_dir(),"running old version pruned"
            assert not (cache/packages["B"][1]).exists(),"obsolete inactive version retained"
        finally:hold.touch()
        time.sleep(.5)
        invoke("D")
        assert not (cache/a).exists(),"old released version was not pruned"
        tags=sorted(p.name for p in cache.iterdir() if p.is_dir())
        assert tags==sorted([packages["C"][1],packages["D"][1]]),tags
        print("E2_LAUNCHER="+json.dumps({"status":"PASS","concurrent_cold_verify":2,
              "strict_verify_rejects_corruption":True,"same_size_repair":True,"missing_file_repair":True,
              "extra_file_repair":True,"background_forwarded":True,"launcher_origin_forwarded":True,
              "active_corrupt_cache_preserved":True,"active_old_version_preserved":True,
              "retained_versions":len(tags),"fixture_repair_ms":repair_ms}),flush=True)

if __name__=="__main__":main()
