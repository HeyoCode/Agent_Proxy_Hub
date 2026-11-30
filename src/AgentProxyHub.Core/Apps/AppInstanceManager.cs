using AgentProxyHub.Core.Models;
using AgentProxyHub.Core.Networking;
using AgentProxyHub.Core.Storage;

namespace AgentProxyHub.Core.Apps;

/// <summary>
/// 多开应用实例（独立 User-Data / Config 目录与独立本地代理端口）生命周期管理服务
/// </summary>
public sealed class AppInstanceManager
{
    public const int InstancePortBase = 17920;

    private readonly HubStateStore _store;
    private readonly AppProxyTakeoverService _takeover;

    public AppInstanceManager(HubStateStore store, AppProxyTakeoverService takeover)
    {
        _store = store;
        _takeover = takeover;
    }

    /// <summary>
    /// 在状态文档中创建一个新的独立配置目录实例（自动分配可用端口并绑定目录）
    /// </summary>
    public ManagedAppInstance CreateInstance(
        HubStateDocument doc,
        string baseSeatId,
        string name,
        string? customProfileDir = null,
        string? boundNodeId = null,
        string? extraArgs = null,
        string? workingDirectory = null)
    {
        var baseSeat = doc.Seats.FirstOrDefault(s => s.Id.Equals(baseSeatId, StringComparison.OrdinalIgnoreCase))
            ?? throw new InvalidOperationException($"未找到基准席位: {baseSeatId}");

        string cleanName = string.IsNullOrWhiteSpace(name) ? $"{baseSeat.Name}-实例" : name.Trim();
        string id = $"inst-{Guid.NewGuid():N}"[..13];

        string profileDir = !string.IsNullOrWhiteSpace(customProfileDir)
            ? customProfileDir.Trim()
            : Path.Combine(
                GetDefaultManagedProfilesRoot(),
                baseSeat.Id,
                id);

        Directory.CreateDirectory(profileDir);

        var usedPorts = doc.Seats.Select(s => s.LocalPort)
            .Concat(doc.Instances.Select(i => i.LocalPort))
            .Concat([doc.Isolation.DefaultMixedPort, doc.HostApiPort])
            .ToHashSet();

        // 避开 sing-box L2 桥接预留端口段 (18020~18199) 与系统已占用端口
        int port = InstancePortBase;
        while (port < 65535 &&
               (usedPorts.Contains(port)
                || (port >= SingBoxSidecarManager.BridgePortBase && port < SingBoxSidecarManager.BridgePortBase + 180)
                || !SingBoxSidecarManager.IsLoopbackPortAvailable(port)))
        {
            port++;
        }

        string resolvedNodeId = !string.IsNullOrWhiteSpace(boundNodeId)
            ? boundNodeId
            : (baseSeat.BoundNodeId ?? doc.Nodes.FirstOrDefault()?.Id ?? "direct-phy");

        var instance = new ManagedAppInstance
        {
            Id = id,
            BaseSeatId = baseSeat.Id,
            Name = cleanName,
            ProfileDir = profileDir,
            LocalPort = port,
            BoundNodeId = resolvedNodeId,
            KillSwitchEnabled = true,
            Enabled = true,
            ExtraArgs = string.IsNullOrWhiteSpace(extraArgs) ? null : extraArgs.Trim(),
            WorkingDirectory = string.IsNullOrWhiteSpace(workingDirectory) ? null : workingDirectory.Trim()
        };

        doc.Instances.Add(instance);
        _store.Save(doc);
        return instance;
    }

    private static string GetHubBaseDir()
    {
        string? envDir = Environment.GetEnvironmentVariable("AGENT_PROXY_HUB_HOME");
        return !string.IsNullOrWhiteSpace(envDir)
            ? envDir.Trim()
            : Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".agent-proxy-hub");
    }

    public static string GetDefaultManagedInstancesRoot() =>
        Path.Combine(GetHubBaseDir(), "instances");

    public static string GetDefaultManagedProfilesRoot() =>
        Path.Combine(GetHubBaseDir(), "profiles");

    /// <summary>
    /// 严格校验目录是否位于受管实例根目录（profiles/ 或历史 instances/）内（防目录穿越与符号链接误删外部用户目录）
    /// </summary>
    public static bool IsInsideManagedInstancesRoot(string? profileDir, string? managedRootOverride = null)
    {
        if (string.IsNullOrWhiteSpace(profileDir)) return false;
        try
        {
            string full = Path.GetFullPath(profileDir.Trim());
            var cmp = OperatingSystem.IsWindows() ? StringComparison.OrdinalIgnoreCase : StringComparison.Ordinal;
            string[] allowedRoots = managedRootOverride != null
                ? [managedRootOverride]
                : [GetDefaultManagedProfilesRoot(), GetDefaultManagedInstancesRoot()];

            bool insideAny = false;
            foreach (string rawRoot in allowedRoots)
            {
                string root = Path.GetFullPath(rawRoot)
                    .TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar) + Path.DirectorySeparatorChar;
                if (full.StartsWith(root, cmp))
                {
                    insideAny = true;
                    break;
                }
            }
            if (!insideAny)
                return false;
            if (Directory.Exists(full) && (File.GetAttributes(full) & FileAttributes.ReparsePoint) != 0)
                return false;
            return true;
        }
        catch { return false; }
    }

    public bool DeleteInstance(HubStateDocument doc, string instanceId, out string message, bool cleanupManagedDir = false, string? managedRootOverride = null)
    {
        int idx = doc.Instances.FindIndex(i => i.Id.Equals(instanceId, StringComparison.OrdinalIgnoreCase));
        if (idx < 0)
        {
            message = $"未找到实例 {instanceId}";
            return false;
        }

        var inst = doc.Instances[idx];
        doc.Instances.RemoveAt(idx);
        _store.Save(doc);

        if (cleanupManagedDir && !string.IsNullOrWhiteSpace(inst.ProfileDir))
        {
            if (IsInsideManagedInstancesRoot(inst.ProfileDir, managedRootOverride))
            {
                try
                {
                    if (Directory.Exists(inst.ProfileDir))
                    {
                        string trashRoot = Path.Combine(
                            Path.GetDirectoryName(Path.GetFullPath(managedRootOverride ?? GetDefaultManagedInstancesRoot()))!,
                            "trash");
                        Directory.CreateDirectory(trashRoot);
                        string safeDest = Path.Combine(trashRoot, $"{Path.GetFileName(inst.ProfileDir)}_{DateTimeOffset.Now:yyyyMMddHHmmss}");
                        Directory.Move(inst.ProfileDir, safeDest);
                        message = $"已移除实例「{inst.Name}」，受管配置目录已安全移入可恢复回收区 ({safeDest})";
                        return true;
                    }
                }
                catch (Exception ex)
                {
                    message = $"已移除实例「{inst.Name}」，但移动受管目录失败（已保留原目录）：{ex.Message}";
                    return true;
                }
            }
            else
            {
                message = $"已解除登记实例「{inst.Name}」（目录位于受管根目录之外，安全策略禁止删除外部目录：{inst.ProfileDir}）";
                return true;
            }
        }

        message = $"已移除实例「{inst.Name}」(保留磁盘目录 {inst.ProfileDir} 以防数据误删)";
        return true;
    }

    public (bool Ok, string Message) LaunchInstance(HubStateDocument doc, string instanceId)
    {
        var inst = doc.Instances.FirstOrDefault(i => i.Id.Equals(instanceId, StringComparison.OrdinalIgnoreCase));
        if (inst == null) return (false, $"未找到实例 {instanceId}");

        var baseSeat = doc.Seats.FirstOrDefault(s => s.Id.Equals(inst.BaseSeatId, StringComparison.OrdinalIgnoreCase));
        if (baseSeat == null) return (false, $"实例基准席位不存在: {inst.BaseSeatId}");

        Directory.CreateDirectory(inst.ProfileDir);
        var virtualSeat = inst.ToVirtualSeat(baseSeat);
        var (ok, msg) = _takeover.LaunchWithProxy(virtualSeat, inst.ProfileDir, inst.ExtraArgs, inst.WorkingDirectory);
        if (ok)
        {
            inst.LastLaunchedAt = DateTimeOffset.UtcNow;
            _store.Save(doc);
        }
        return (ok, msg);
    }
}
