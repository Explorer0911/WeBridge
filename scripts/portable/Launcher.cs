using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.IO.Compression;
using System.Reflection;
using System.Security.Cryptography;
using System.Security.Principal;
using System.Threading;
using System.Windows.Forms;

[assembly: AssemblyTitle("WeBridge")]
[assembly: AssemblyProduct("WeBridge")]

internal static class Launcher {
    private const string ProductName = "WeBridge";
    private const string LauncherVariable = "WEBRIDGE_PORTABLE_LAUNCHER";

    private sealed class Entry {
        public string Hash;
        public long Size;
    }

    private static string Hash(Stream stream) {
        using (SHA256 sha = SHA256.Create())
            return BitConverter.ToString(sha.ComputeHash(stream)).Replace("-", "");
    }

    private static bool IsTag(string name) {
        if (name.Length != 64) return false;
        foreach (char c in name)
            if (!((c >= '0' && c <= '9') || (c >= 'A' && c <= 'F'))) return false;
        return true;
    }

    private static bool IsReparse(string path) {
        return (File.GetAttributes(path) & FileAttributes.ReparsePoint) != 0;
    }

    private static Dictionary<string, Entry> ReadManifest(Assembly assembly) {
        var entries = new Dictionary<string, Entry>(StringComparer.OrdinalIgnoreCase);
        using (Stream stream = assembly.GetManifestResourceStream("payload.sha256"))
        using (var reader = new StreamReader(stream)) {
            string line;
            while ((line = reader.ReadLine()) != null) {
                string[] fields = line.Split('\t');
                long size;
                if (fields.Length != 3 || !IsTag(fields[0]) ||
                    !long.TryParse(fields[1], NumberStyles.None, CultureInfo.InvariantCulture, out size) || size < 0)
                    throw new InvalidDataException("无效的便携资源清单。");
                string path = fields[2];
                foreach (string part in path.Split('/'))
                    if (part.Length == 0 || part == "." || part == ".." || part.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0 || part.EndsWith(".") || part.EndsWith(" "))
                        throw new InvalidDataException("无效的便携资源路径。");
                entries.Add(path, new Entry { Hash = fields[0], Size = size });
            }
        }
        if (!entries.ContainsKey("WeBridge.exe")) throw new InvalidDataException("缺少主程序。");
        return entries;
    }

    private static bool VerifyDirectory(string dir, string prefix, Dictionary<string, Entry> expected, ref int count) {
        if (IsReparse(dir)) return false;
        foreach (string file in Directory.GetFileSystemEntries(dir)) {
            if (IsReparse(file)) return false;
            string relative = prefix + Path.GetFileName(file);
            if (Directory.Exists(file)) {
                if (!VerifyDirectory(file, relative + "/", expected, ref count)) return false;
            } else {
                Entry entry;
                if (!expected.TryGetValue(relative, out entry) || new FileInfo(file).Length != entry.Size) return false;
                using (Stream stream = File.OpenRead(file))
                    if (Hash(stream) != entry.Hash) return false;
                count++;
            }
        }
        return true;
    }

    private static bool Valid(string root, Dictionary<string, Entry> expected) {
        try {
            int count = 0;
            return Directory.Exists(root) && VerifyDirectory(root, "", expected, ref count) && count == expected.Count;
        } catch (IOException) { return false; }
          catch (UnauthorizedAccessException) { return false; }
    }

    private static bool InDirectory(string file, string directory) {
        return Path.GetFullPath(file).StartsWith(Path.GetFullPath(directory).TrimEnd(Path.DirectorySeparatorChar) + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase);
    }

    // Include sidecars in the check; never remove a cache with a live process.
    // If inspection of a potentially relevant process fails, retain the cache.
    private static bool Active(string root, Dictionary<string, Entry> expected) {
        var names = new HashSet<string>(StringComparer.OrdinalIgnoreCase) { ProductName, "tunnel-client", "tsnet-funnel", "aria2c", "7z", "jq" };
        foreach (string entry in expected.Keys)
            if (entry.EndsWith(".exe", StringComparison.OrdinalIgnoreCase)) names.Add(Path.GetFileNameWithoutExtension(entry));
        foreach (string name in names) {
            foreach (Process process in Process.GetProcessesByName(name)) {
                using (process) {
                    try {
                        if (!process.HasExited && InDirectory(process.MainModule.FileName, root)) return true;
                    } catch (InvalidOperationException) {
                        // Exited between enumeration and inspection.
                        try { if (!process.HasExited) return true; } catch { return true; }
                    } catch (System.ComponentModel.Win32Exception) { return true; }
                }
            }
        }
        return false;
    }

    private static FileStream LockCache(string parent) {
        string path = Path.Combine(parent, ".launcher.lock");
        Stopwatch watch = Stopwatch.StartNew();
        while (true) {
            try {
                if (File.Exists(path) && IsReparse(path)) throw new UnauthorizedAccessException("便携缓存锁路径异常。");
                return new FileStream(path, FileMode.OpenOrCreate, FileAccess.ReadWrite, FileShare.None);
            } catch (IOException) {
                if (watch.Elapsed.TotalSeconds >= 15) throw;
                Thread.Sleep(100);
            }
        }
    }

    private static bool OrdinaryTree(string root) {
        if (IsReparse(root)) return false;
        foreach (string path in Directory.GetFileSystemEntries(root)) {
            if (IsReparse(path)) return false;
            if (Directory.Exists(path) && !OrdinaryTree(path)) return false;
        }
        return true;
    }

    private static void DeleteUnused(string directory, Dictionary<string, Entry> expected) {
        try {
            if (!Active(directory, expected) && OrdinaryTree(directory)) Directory.Delete(directory, true);
        } catch (IOException) { }
          catch (UnauthorizedAccessException) { }
    }

    private static void MoveDirectory(string source, string destination) {
        // Windows scanners can briefly hold a newly extracted executable or
        // directory. Retry only while the source still exists and the target
        // remains absent; never overwrite an existing destination.
        Stopwatch watch = Stopwatch.StartNew();
        while (true) {
            try { Directory.Move(source, destination); return; }
            catch (IOException) {
                if (watch.Elapsed.TotalSeconds >= 4 || !Directory.Exists(source) ||
                    Directory.Exists(destination) || File.Exists(destination)) throw;
            }
            catch (UnauthorizedAccessException) {
                if (watch.Elapsed.TotalSeconds >= 4 || !Directory.Exists(source) ||
                    Directory.Exists(destination) || File.Exists(destination)) throw;
            }
            Thread.Sleep(150);
        }
    }

    private static void EnsurePayload(ZipArchive zip, string root, string parent, Dictionary<string, Entry> expected, bool check) {
        if (Valid(root, expected)) return;
        bool existing = Directory.Exists(root);
        if (existing && check) throw new IOException("便携缓存校验失败，请正常启动以修复。");
        if (existing && (Active(root, expected) || !OrdinaryTree(root)))
            throw new IOException("便携缓存正在使用或路径异常，请退出 WeBridge 后重试。");
        string stage = Path.Combine(parent, "stage-" + Guid.NewGuid().ToString("N"));
        string retired = null;
        Directory.CreateDirectory(stage);
        try {
            zip.ExtractToDirectory(stage);
            if (!Valid(stage, expected)) throw new IOException("解包资源校验失败。");
            if (existing) {
                // Recheck immediately before moving the old directory.
                if (Active(root, expected)) throw new IOException("便携缓存正在使用。");
                retired = Path.Combine(parent, "repair-" + Guid.NewGuid().ToString("N"));
                MoveDirectory(root, retired);
            }
            try { MoveDirectory(stage, root); }
            catch {
                if (retired != null && !Directory.Exists(root)) MoveDirectory(retired, root);
                throw;
            }
            if (retired != null) DeleteUnused(retired, expected);
        } finally {
            if (Directory.Exists(stage)) DeleteUnused(stage, expected);
        }
    }

    private static void Prune(string parent, string root, Dictionary<string, Entry> expected) {
        // Keep the current version and the most recently used other version,
        // plus every active or inaccessible version. Unknown folders are untouched.
        var others = new List<DirectoryInfo>();
        foreach (DirectoryInfo info in new DirectoryInfo(parent).GetDirectories()) {
            if ((info.Attributes & FileAttributes.ReparsePoint) != 0) continue;
            if (IsTag(info.Name) && !String.Equals(info.FullName, root, StringComparison.OrdinalIgnoreCase))
                others.Add(info);
            else if ((info.Name.StartsWith("stage-") || info.Name.StartsWith("repair-")) &&
                     info.Name.Length == info.Name.IndexOf('-') + 1 + 32 &&
                     info.LastWriteTimeUtc < DateTime.UtcNow.AddDays(-1)) {
                Guid unused;
                if (Guid.TryParseExact(info.Name.Substring(info.Name.IndexOf('-') + 1), "N", out unused))
                    DeleteUnused(info.FullName, expected);
            }
        }
        others.Sort((a,b) => b.LastWriteTimeUtc.CompareTo(a.LastWriteTimeUtc));
        for (int i = 1; i < others.Count; i++) DeleteUnused(others[i].FullName, expected);
    }

    [STAThread]
    private static int Main(string[] args) {
        try {
            bool check = args.Length == 1 && args[0] == "--verify";
            bool background = args.Length == 1 && args[0] == "--background";
            if (!check && !background && args.Length != 0) throw new ArgumentException("参数无效。");
            if (new WindowsPrincipal(WindowsIdentity.GetCurrent()).IsInRole(WindowsBuiltInRole.Administrator))
                throw new InvalidOperationException("请使用普通用户权限启动便携版。");
            Assembly assembly = Assembly.GetExecutingAssembly();
            string parent = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), ProductName, "portable");
#if PORTABLE_TEST
            parent = Environment.GetEnvironmentVariable("WEBRIDGE_TEST_CACHE");
            if (String.IsNullOrEmpty(parent) || !Path.IsPathRooted(parent)) throw new ArgumentException("isolated cache required");
#endif
            Directory.CreateDirectory(parent);
            if (IsReparse(parent) || IsReparse(Path.GetDirectoryName(parent))) throw new IOException("便携缓存路径异常。");
            using (FileStream cacheLock = LockCache(parent))
            using (Stream archive = assembly.GetManifestResourceStream("payload.zip")) {
                string tag = Hash(archive);
                archive.Position = 0;
                string root = Path.Combine(parent, tag);
                var expected = ReadManifest(assembly);
                using (var zip = new ZipArchive(archive, ZipArchiveMode.Read))
                    EnsurePayload(zip, root, parent, expected, check);
                if (check) return 0;
                // Recency is advisory. Windows can hold the directory open as
                // the current working directory of the running primary.
                try { Directory.SetLastWriteTimeUtc(root, DateTime.UtcNow); }
                catch (IOException) { }
                catch (UnauthorizedAccessException) { }
                var start = new ProcessStartInfo(Path.Combine(root, ProductName + ".exe")) {
                    WorkingDirectory = root, UseShellExecute = false,
                    Arguments = background ? "--background" : ""
                };
                start.EnvironmentVariables[LauncherVariable] = Path.GetFullPath(assembly.Location);
                using (Process child = Process.Start(start)) {
                    if (child == null) throw new IOException("主程序启动失败。");
                }
                // A cleanup failure must not turn a successful launch into an error.
                try { Prune(parent, root, expected); }
                catch (IOException) { }
                catch (UnauthorizedAccessException) { }
            }
            return 0;
        } catch (Exception e) {
            Console.Error.WriteLine(e.ToString());
#if !PORTABLE_TEST
            if (Array.IndexOf(args, "--verify") < 0)
                MessageBox.Show(e.Message, ProductName, MessageBoxButtons.OK, MessageBoxIcon.Error);
#endif
            return 1;
        }
    }
}
