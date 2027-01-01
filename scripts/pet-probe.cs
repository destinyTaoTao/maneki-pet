using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;

// 在角色后面放置临时纯白底，排除透过透明区看到的编辑器光标等变化。
// DwmFlush 为屏幕采样提供时钟。它不保证每次都采到一个合成帧，必须同时报告采样间隙。
namespace Maneki {
    public static class PetProbe {
        [StructLayout(LayoutKind.Sequential)]
        struct Rect { public int X, Y, Right, Bottom; }

        [StructLayout(LayoutKind.Sequential)]
        struct Info {
            public int Size, Width, Height;
            public ushort Planes, Depth;
            public int Compression, Bytes, X, Y, Colors, Important;
        }

        [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
        [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out int process);
        [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr hwnd, out Rect r);
        [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr hwnd);
        [DllImport("user32.dll")] static extern int GetWindowLongW(IntPtr hwnd, int index);
        delegate bool WindowCallback(IntPtr window, IntPtr arg);
        [DllImport("user32.dll")] static extern bool EnumWindows(WindowCallback visit, IntPtr arg);
        [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassNameW(IntPtr hwnd, StringBuilder name, int size);

        // V3 的分身共用角色窗口类前缀，须排除 WS_EX_TRANSPARENT 的穿透窗口。
        public static IntPtr NativePet(int pid) {
            var result = IntPtr.Zero;
            var name = new StringBuilder(128);
            EnumWindows((hwnd, arg) => {
                GetWindowThreadProcessId(hwnd, out int owner);
                if (owner == pid && IsWindowVisible(hwnd) && GetClassNameW(hwnd, name, name.Capacity) > 0 &&
                    (name.ToString() == "ManekiNativePet" ||
                     (name.ToString().StartsWith($"ManekiV3PetWindow_{pid}_", StringComparison.Ordinal) &&
                      (GetWindowLongW(hwnd, -20) & 0x20) == 0))) {
                    result = hwnd;
                    return false;
                }
                return true;
            }, IntPtr.Zero);
            return result;
        }
        [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr CreateWindowExW(int ex, string cls, string title, uint style, int x, int y, int w, int h, IntPtr parent, IntPtr menu, IntPtr instance, IntPtr param);
        [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr hwnd, IntPtr after, int x, int y, int w, int h, uint flags);
        [DllImport("user32.dll")] static extern bool UpdateWindow(IntPtr hwnd);
        [DllImport("user32.dll")] static extern bool DestroyWindow(IntPtr hwnd);
        [DllImport("user32.dll")] static extern IntPtr GetDC(IntPtr hwnd);
        [DllImport("user32.dll")] static extern int ReleaseDC(IntPtr hwnd, IntPtr dc);
        [DllImport("gdi32.dll")] static extern IntPtr CreateCompatibleDC(IntPtr dc);
        [DllImport("gdi32.dll")] static extern IntPtr CreateDIBSection(IntPtr dc, ref Info info, int usage, out IntPtr data, IntPtr file, uint offset);
        [DllImport("gdi32.dll")] static extern IntPtr SelectObject(IntPtr dc, IntPtr obj);
        [DllImport("gdi32.dll")] static extern bool DeleteObject(IntPtr obj);
        [DllImport("gdi32.dll")] static extern bool DeleteDC(IntPtr dc);
        [DllImport("gdi32.dll")] static extern bool GdiFlush();
        [DllImport("gdi32.dll")] static extern bool BitBlt(IntPtr dst, int x, int y, int w, int h, IntPtr src, int sx, int sy, int flags);
        [DllImport("dwmapi.dll")] static extern int DwmFlush();

        public struct Sample { public int Edge; public double Ms; public bool Changed; }

        static Rect Position(IntPtr hwnd, int expected) {
            int pid;
            GetWindowThreadProcessId(hwnd, out pid);
            Rect r;
            if (pid != expected || !IsWindowVisible(hwnd) || !GetWindowRect(hwnd, out r))
                throw new InvalidOperationException("窗口已关闭或切换。");
            return r;
        }

        static bool Changed(int[] before, int[] after) {
            // 至少 16 个非相同 RGB 像素，忽略单点抖动和未使用的最高字节。
            int count = 0;
            for (int i = 0; i < before.Length; i++) {
                if (((before[i] ^ after[i]) & 0xffffff) != 0 && ++count >= 16) return true;
            }
            return false;
        }

        public static Sample[] Measure(IntPtr hwnd, int pid, bool native, int seconds) {
            IntPtr previous = SetThreadDpiAwarenessContext(new IntPtr(-4));
            IntPtr none = IntPtr.Zero, back = none, screen = none, dc = none, bmp = none, saved = none;
            try {
                var r = Position(hwnd, pid);
                int width = r.Right - r.X, height = r.Bottom - r.Y;
                int edge = native ? width : (int)Math.Round(width * 224.0 / 300);
                if (edge < 112 || edge > 1120 || Math.Abs(height - (native ? width : width * 1.2)) > 2)
                    throw new InvalidOperationException("不是标准桌宠窗口。");
                int x = r.X + (width - edge) / 2;
                int y = r.Bottom - edge - (native ? 0 : (int)Math.Round(height * 12.0 / 360));
                // WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST，WS_DISABLED | WS_POPUP | SS_WHITERECT。
                back = CreateWindowExW(0x08000088, "STATIC", "", 0x88000006, x, y, edge, edge, none, none, none, none);
                if (back == none || !SetWindowPos(back, hwnd, x, y, edge, edge, 0x50) || !UpdateWindow(back))
                    throw new InvalidOperationException("无法创建纯色底。");
                screen = GetDC(none);
                dc = CreateCompatibleDC(screen);
                var info = new Info { Size=40, Width=edge, Height=-edge, Planes=1, Depth=32 };
                IntPtr data;
                bmp = CreateDIBSection(screen, ref info, 0, out data, none, 0);
                if (screen == none || dc == none || bmp == none || data == none) throw new InvalidOperationException("位图不可用。");
                saved = SelectObject(dc, bmp);
                var samples = new List<Sample>();
                var a = new int[edge*edge];
                var b = new int[edge*edge];
                DwmFlush();
                DwmFlush();
                var clock = Stopwatch.StartNew();
                double first = 0;
                do {
                    if (DwmFlush() < 0) throw new InvalidOperationException("桌面合成不可用。");
                    if (!r.Equals(Position(hwnd, pid))) throw new InvalidOperationException("采样时窗口移动了，请暂停漫游。");
                    if (!BitBlt(dc,0,0,edge,edge,screen,x,y,0x40cc0020) || !GdiFlush()) throw new InvalidOperationException("无法读取屏幕。");
                    double time = clock.Elapsed.TotalMilliseconds;
                    Marshal.Copy(data, b, 0, b.Length);
                    if (samples.Count == 0) first = time;
                    if ((b[0]&0xffffff) != 0xffffff || (b[b.Length-1]&0xffffff) != 0xffffff)
                        throw new InvalidOperationException("纯色背景被遮挡，结果无效。");
                    samples.Add(new Sample { Edge=edge, Ms=time-first, Changed=Changed(a,b) });
                    var tmp = a; a = b; b = tmp;
                } while (clock.Elapsed.TotalMilliseconds - first < seconds * 1000);
                return samples.ToArray();
            } finally {
                if (saved != none) SelectObject(dc, saved);
                if (bmp != none) DeleteObject(bmp);
                if (dc != none) DeleteDC(dc);
                if (screen != none) ReleaseDC(none, screen);
                if (back != none) DestroyWindow(back);
                if (previous != none) SetThreadDpiAwarenessContext(previous);
            }
        }
    }
}
