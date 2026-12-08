// 节点经 ssh 在 Windows 上执行时的两个辅助,由 `win install` 编译成 MullionWin.dll。
//
// Guard():Windows 版 sshd 在客户端断开时只结束自己的会话进程,**不结束** shell 及其子孙
// (2026-12-07 实测:ping 在 ssh 被 kill 之后照跑)。这里把当前 shell 放进一个 Job,
// 后台线程盯着父进程(sshd 会话进程),它一消失就 TerminateJobObject 连坐整棵树。
//
// 只在**不复用连接**时成立:节点侧开了 ControlMaster 的话,会话进程跟着连接活,单条命令被
// 中断后 shell 照样活着、父进程也在(实测);改查 stdout 管道状态(CLOSING)也探测不到。
// 所以 `win` 强制 ControlPath=none。
//
// 刻意**不设** KILL_ON_JOB_CLOSE。不过实测 Windows sshd 自己会在命令正常结束时清掉会话里
// 起的全部进程(裸 ssh、无本看门狗也一样),常驻进程本就活不过命令 —— 要常驻请走 `win launch`。
//
// DpiAware()/WindowRect():截屏用,只在桌面会话里(计划任务)调用。
using System;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Threading;

public static class MullionWin
{
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
    static extern IntPtr CreateJobObject(IntPtr attr, string name);
    [DllImport("kernel32.dll")]
    static extern bool AssignProcessToJobObject(IntPtr job, IntPtr proc);
    [DllImport("kernel32.dll")]
    static extern bool TerminateJobObject(IntPtr job, uint code);
    [DllImport("kernel32.dll")]
    static extern IntPtr GetCurrentProcess();
    [DllImport("ntdll.dll")]
    static extern int NtQueryInformationProcess(IntPtr h, int cls, ref Pbi pbi, int len, out int ret);
    [DllImport("user32.dll")]
    static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")]
    static extern bool PrintWindow(IntPtr hwnd, IntPtr hdc, uint flags);
    const uint PW_RENDERFULLCONTENT = 2;
    [DllImport("user32.dll")]
    static extern bool GetWindowRect(IntPtr hwnd, out Rect r);

    // PROCESS_BASIC_INFORMATION;x64 下 NTSTATUS/KPRIORITY 都按指针宽度对齐,全用 IntPtr 恰好对上
    [StructLayout(LayoutKind.Sequential)]
    struct Pbi
    {
        public IntPtr ExitStatus, PebBaseAddress, AffinityMask, BasePriority, UniqueProcessId, ParentPid;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct Rect { public int Left, Top, Right, Bottom; }

    static int ParentPid()
    {
        var p = new Pbi();
        int ret;
        if (NtQueryInformationProcess(GetCurrentProcess(), 0, ref p, Marshal.SizeOf(p), out ret) != 0) return 0;
        return p.ParentPid.ToInt32();
    }

    static bool Alive(Process p, int pid)
    {
        try { return !p.HasExited; }
        catch
        {
            // 拿不到 SYNCHRONIZE 权限时退回按 PID 查(PID 复用的窗口极小,接受)
            try { Process.GetProcessById(pid); return true; } catch { return false; }
        }
    }

    /// 返回 "guarded parent=N" 表示生效;其余返回值是没生效的原因,调用方应告警而不是静默。
    public static string Guard()
    {
        int parent = ParentPid();
        if (parent == 0) return "no-parent-pid";
        Process pp;
        try { pp = Process.GetProcessById(parent); } catch { return "parent-gone"; }
        IntPtr job = CreateJobObject(IntPtr.Zero, null);
        if (job == IntPtr.Zero) return "create-job-failed";
        if (!AssignProcessToJobObject(job, GetCurrentProcess())) return "assign-job-failed err=" + Marshal.GetLastWin32Error();
        var t = new Thread(() =>
        {
            while (Alive(pp, parent)) Thread.Sleep(300);
            TerminateJobObject(job, 255);
        });
        t.IsBackground = true;
        t.Start();
        return "guarded parent=" + parent;
    }

    public static void DpiAware() { SetProcessDPIAware(); }

    public static Rect WindowRect(IntPtr hwnd)
    {
        Rect r;
        GetWindowRect(hwnd, out r);
        return r;
    }

    /// 截窗口自身内容。不用 CopyFromScreen:那是截屏幕上那块区域,窗口被挡住时截到的是挡在前面的东西(实测)。
    /// 最小化的窗口拿到的是黑图。
    public static System.Drawing.Bitmap CaptureWindow(IntPtr hwnd)
    {
        Rect r = WindowRect(hwnd);
        var bmp = new System.Drawing.Bitmap(Math.Max(r.Right - r.Left, 1), Math.Max(r.Bottom - r.Top, 1));
        using (var g = System.Drawing.Graphics.FromImage(bmp))
        {
            IntPtr hdc = g.GetHdc();
            try { PrintWindow(hwnd, hdc, PW_RENDERFULLCONTENT); }
            finally { g.ReleaseHdc(hdc); }
        }
        return bmp;
    }
}
