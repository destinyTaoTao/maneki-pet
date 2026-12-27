using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Threading;
using Microsoft.Win32.SafeHandles;

// 仅短时测试。只在内存里按父 PID 和创建时间关联子进程，不读取参数、窗口或用量内容。
namespace Maneki {
    public static class UsageProbe {
        [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)]
        struct Entry {
            public int Size, Usage, Pid;
            public UIntPtr Heap;
            public int Module, Threads, Parent, Priority, Flags;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst=260)] public string Name;
        }
        [StructLayout(LayoutKind.Sequential)]
        struct Memory {
            public int Size, Faults;
            public long PeakWorking, Working, PeakPaged, Paged, PeakNonPaged, NonPaged, Page, PeakPage, Private;
        }
        [DllImport("kernel32.dll")] static extern SafeFileHandle CreateToolhelp32Snapshot(int flags, int pid);
        [DllImport("kernel32.dll", CharSet=CharSet.Unicode)] static extern bool Process32FirstW(SafeFileHandle snapshot, ref Entry entry);
        [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)] static extern bool Process32NextW(SafeFileHandle snapshot, ref Entry entry);
        [DllImport("kernel32.dll")] static extern SafeProcessHandle OpenProcess(int access, bool inherit, int pid);
        [DllImport("kernel32.dll")] static extern uint WaitForSingleObject(SafeProcessHandle process, uint ms);
        [DllImport("kernel32.dll")] static extern bool GetProcessTimes(SafeProcessHandle process, out long start, out long end, out long kernel, out long user);
        [DllImport("kernel32.dll")] static extern bool K32GetProcessMemoryInfo(SafeProcessHandle process, out Memory data, int size);

        static Dictionary<int, List<Entry>> Children() {
            using var snapshot = CreateToolhelp32Snapshot(2, 0);
            var row = new Entry { Size = Marshal.SizeOf<Entry>() };
            if (snapshot.IsInvalid || !Process32FirstW(snapshot, ref row))
                throw new InvalidOperationException("无法采集进程快照。");
            var graph = new Dictionary<int, List<Entry>>();
            do {
                if (!graph.TryGetValue(row.Parent, out var children)) graph[row.Parent] = children = new List<Entry>();
                children.Add(row);
            } while (Process32NextW(snapshot, ref row));
            if (Marshal.GetLastWin32Error() != 18) // ERROR_NO_MORE_FILES
                throw new InvalidOperationException("进程快照枚举不完整。");
            return graph;
        }

        // 保持已观察到的句柄到测试结束，短命子进程退出后仍能取到内核态与用户态的累计 CPU。
        sealed class Member {
            public SafeProcessHandle Handle;
            public string Group;
            public bool Runtime;
            public long Created, Base;
            public bool Alive => WaitForSingleObject(Handle, 0) switch {
                0 => false, 258 => true,
                _ => throw new InvalidOperationException("无法确认采样进程状态。")
            };
            public long Cpu(out long end) {
                if (!GetProcessTimes(Handle, out Created, out end, out long kernel, out long user))
                    throw new InvalidOperationException("无法读取进程 CPU。");
                return kernel + user - Base;
            }
        }

        public class Cost {
            public int Seen, DirectChildren, AliveAtEnd;
            public double CpuMs, PeakMiB, AtTotalPeakMiB;
        }

        public class Report {
            public int Samples, MissedReads;
            public double Seconds, MaxGapMs, PeakMiB, CpuMs, CpuPercent;
            public Dictionary<string, Cost> Groups = new Dictionary<string, Cost>();
        }

        public static Report Measure(int desktop, int runtime, int seconds) =>
            Collect(desktop, runtime, seconds, 0, null);

        // 短测保留进程句柄到最后，已退出子进程的 CPU 时间不会随 PID 消失。
        public static List<object> Series(int desktop, int runtime, int seconds, int interval) {
            if (interval < 2 || interval > 3600) throw new ArgumentOutOfRangeException(nameof(interval));
            var rows = new List<object>();
            var report = Collect(desktop, runtime, seconds, interval, rows);
            if (report.MissedReads != 0) throw new InvalidOperationException("存在未能读取的进程，不能确认完整开销。");
            return rows;
        }

        // 长测逐行写入磁盘，按同一组原始进程句柄取样，不累计保留整天的样本。
        public static Report Observe(int desktop, int runtime, int seconds, int interval, Action<object> write) {
            if (interval < 5 || interval > 60) throw new ArgumentOutOfRangeException(nameof(interval));
            return Collect(desktop, runtime, seconds, interval, null, write ?? throw new ArgumentNullException(nameof(write)));
        }

        static Report Collect(int desktop, int runtime, int seconds, int interval, List<object> rows, Action<object> write = null) {
            if (write == null && rows != null) write = rows.Add;
            using var d = Process.GetProcessById(desktop);
            using var r = Process.GetProcessById(runtime);
            if (IntPtr.Size != 8 || (d.ProcessName != "maneki-native" && d.ProcessName != "maneki-desktop")
                || r.ProcessName != "maneki-runtime" || seconds < 1 || seconds > (rows != null ? 300 : write == null ? 60 : 25*3600))
                throw new ArgumentException("请使用 64 位 PowerShell 并确认桌面与后台进程。");

            var report = new Report();
            var members = new Dictionary<int, Member>();
            var since = DateTime.UtcNow.ToFileTimeUtc();
            var clock = Stopwatch.StartNew();
            bool Register(int pid, string group, long earliest, long latest, bool isRuntime = false) {
                var h = OpenProcess(0x101000, false, pid); // SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION
                try {
                    if (h.IsInvalid) { report.MissedReads++; return false; }
                    var member = new Member { Handle = h, Group = group, Runtime = isRuntime };
                    long cpu = member.Cpu(out _);
                    if (member.Created < earliest || member.Created > latest) return false;
                    if (member.Created <= since) member.Base = cpu;
                    members.Add(pid, member);
                    if (!report.Groups.ContainsKey(group)) report.Groups.Add(group, new Cost());
                    report.Groups[group].Seen++;
                    return true;
                } finally {
                    if (!members.ContainsKey(pid)) h.Dispose();
                }
            }

            try {
                long ds = d.StartTime.ToFileTimeUtc(), rs = r.StartTime.ToFileTimeUtc();
                if (!Register(desktop, "Desktop", ds, ds) || !Register(runtime, "Runtime", rs, rs, true))
                    throw new InvalidOperationException("进程已更换或无法读取。");
                double last = 0, first = 0, previousCpu = 0;
                while (true) {
                    var graph = Children();
                    var parents = new Queue<int>(members.Keys);
                    while (parents.Count > 0) {
                        int id = parents.Dequeue();
                        if (!graph.TryGetValue(id, out var children)) continue;
                        var parent = members[id];
                        long end = long.MaxValue;
                        if (!parent.Alive) parent.Cpu(out end);
                        foreach (var entry in children) {
                            if (members.ContainsKey(entry.Pid)) continue;
                            string group = parent.Group;
                            if (id == desktop || id == runtime) {
                                switch (entry.Name.ToLowerInvariant()) {
                                    case "maneki-usage.exe": group = "Reader"; break;
                                    case "codex.exe": group = "Codex"; break;
                                    case "agy.exe": group = "Antigravity"; break;
                                    case "msedgewebview2.exe": group = "WebView2"; break;
                                    default: group = "Other"; break;
                                }
                            }
                            bool runtimeName = entry.Name.Equals("maneki-runtime.exe", StringComparison.OrdinalIgnoreCase);
                            if (Register(entry.Pid, group, parent.Created, end, runtimeName)) {
                                if (id == desktop || id == runtime) report.Groups[group].DirectChildren++;
                                parents.Enqueue(entry.Pid);
                            }
                        }
                    }

                    if (!members[desktop].Alive || !members[runtime].Alive)
                        throw new InvalidOperationException("指定的桌面或后台进程已退出。");
                    var sample = new Dictionary<string, double>();
                    double total = 0, ticks = 0;
                    int live = 0, runtimes = 0;
                    foreach (var p in members.Values) {
                        if (write != null) ticks += p.Cpu(out _);
                        if (!p.Alive) continue;
                        if (p.Runtime) runtimes++;
                        live++;
                        if (!K32GetProcessMemoryInfo(p.Handle, out var mem, Marshal.SizeOf<Memory>())) {
                            report.MissedReads++;
                            continue;
                        }
                        double mib = mem.Private / 1048576.0;
                        sample[p.Group] = sample.GetValueOrDefault(p.Group) + mib;
                        total += mib;
                    }
                    foreach (var pair in report.Groups) {
                        double mib = sample.GetValueOrDefault(pair.Key);
                        pair.Value.PeakMiB = Math.Max(pair.Value.PeakMiB, mib);
                        if (total > report.PeakMiB) pair.Value.AtTotalPeakMiB = mib;
                    }
                    report.PeakMiB = Math.Max(report.PeakMiB, total);
                    report.Samples++;
                    double now = clock.Elapsed.TotalMilliseconds;
                    report.MaxGapMs = Math.Max(report.MaxGapMs, now - last);
                    if (write != null) {
                        if (report.Samples == 1) first = now;
                        double elapsed = (now - first) / 1000;
                        double? cpu = report.Samples == 1 ? (double?)null :
                            Math.Round(100 * (ticks - previousCpu) / TimeSpan.TicksPerMillisecond / (now - last) / Environment.ProcessorCount, 3);
                        write(new {
                            ElapsedSeconds = Math.Round(elapsed, 3), Processes = live, TotalMiB = Math.Round(total, 3),
                            MissedReads = report.MissedReads,
                            DesktopMiB = Math.Round(sample["Desktop"], 3), WebView2MiB = Math.Round(sample.GetValueOrDefault("WebView2"), 3),
                            RuntimeMiB = Math.Round(sample["Runtime"], 3), RuntimeProcesses = runtimes, CpuPercent = cpu
                        });
                        last = now;
                        previousCpu = ticks;
                        if (elapsed >= seconds) break;
                        // 与慢速采样器一样，跨过的时间段只记缺口，不补造读数。
                        double next = Math.Min(seconds, interval * (1 + Math.Floor(elapsed / interval)));
                        double wait = first + next * 1000 - clock.Elapsed.TotalMilliseconds;
                        if (wait > 0) Thread.Sleep((int)Math.Ceiling(wait));
                        continue;
                    }
                    last = now;
                    if (now >= seconds * 1000) break;
                    Thread.Sleep(10);
                }
                foreach (var p in members.Values) {
                    var group = report.Groups[p.Group];
                    if (p.Alive) group.AliveAtEnd++;
                    double ms = p.Cpu(out _) / 10000.0;
                    group.CpuMs += ms;
                    report.CpuMs += ms;
                }
                report.Seconds = clock.Elapsed.TotalSeconds;
                report.CpuPercent = report.CpuMs / (10 * report.Seconds * Environment.ProcessorCount);
                return report;
            } finally {
                foreach (var p in members.Values) p.Handle.Dispose();
            }
        }
    }
}
