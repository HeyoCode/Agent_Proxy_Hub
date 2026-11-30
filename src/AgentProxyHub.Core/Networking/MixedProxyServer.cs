using System.Buffers;
using System.Buffers.Binary;
using System.Collections.Concurrent;
using System.Diagnostics;
using System.Net;
using System.Net.Sockets;
using System.Text;
using AgentProxyHub.Core.Diagnostics;
using AgentProxyHub.Core.Models;

namespace AgentProxyHub.Core.Networking;

/// <summary>
/// 多端口混合入站代理引擎：
/// - 首字节自动识别 SOCKS5 / SOCKS4 / HTTP CONNECT / HTTP
/// - 实时记录上下行流量字节、并发连接、Fake-IP SNI 还原数、熔断拦截数与近期 20 条穿透审计摘要
/// - 严格执行 Fail-Close 防串 IP 熔断锁
/// </summary>
public sealed class MixedProxyServer : IDisposable
{
    private sealed class SeatListenerState
    {
        public required AppSeat Seat { get; set; }
        public int BoundConfigPort { get; set; } = -1;
        public bool BoundIpv6 { get; set; }
        public TcpListener? Listener { get; set; }
        public TcpListener? ListenerV6 { get; set; }
        public CancellationTokenSource? Cts { get; set; }
        public long ActiveConnections;
        public long TotalConnections;
        public long BytesTx;
        public long BytesRx;
        public long LastSampleBytesTx;
        public long LastSampleBytesRx;
        public long LastSampleTimestamp = Stopwatch.GetTimestamp();
        public long BytesTxPerSec;
        public long BytesRxPerSec;
        public long SniRecoveredCount;
        public long KillSwitchBlockedCount;
        public long Ipv6BlockedCount;
        public string? LastEffectiveNodeName;
        public readonly object ConnLogLock = new();
        public readonly LinkedList<RecentConnectionEntry> RecentConnections = new();
    }

    private readonly UpstreamConnector _connector;
    private readonly ConcurrentDictionary<string, SeatListenerState> _seats = new();
    private readonly object _configLock = new();
    private readonly CancellationTokenSource _rateSamplerCts = new();
    private List<ProxyNode> _nodes = new();
    private IsolationSettings _isolation = new();
    private bool _disposed;

    public MixedProxyServer(UpstreamConnector connector)
    {
        _connector = connector;
        _ = RunRateSamplerLoopAsync(_rateSamplerCts.Token);
    }

    public void UpdateTopology(IReadOnlyList<AppSeat> seats, IReadOnlyList<ProxyNode> nodes, IsolationSettings isolation)
    {
        lock (_configLock)
        {
            bool ipv6Changed = _isolation.EnableIpv6 != isolation.EnableIpv6;
            _nodes = nodes.ToList();
            _isolation = isolation;

            var targetIds = seats.Select(s => s.Id).ToHashSet(StringComparer.Ordinal);
            foreach (var existingId in _seats.Keys.ToList())
            {
                if (!targetIds.Contains(existingId) && _seats.TryRemove(existingId, out var removed))
                {
                    StopListener(removed);
                }
            }

            foreach (var seat in seats)
            {
                var st = _seats.GetOrAdd(seat.Id, _ => new SeatListenerState { Seat = seat });
                bool portChanged = st.BoundConfigPort != seat.LocalPort;
                bool v6Mismatch = st.BoundIpv6 != isolation.EnableIpv6;
                st.Seat = seat;

                if (!seat.Enabled || seat.LocalPort < 0)
                {
                    StopListener(st);
                }
                else if (st.Listener == null || portChanged || v6Mismatch || ipv6Changed)
                {
                    StopListener(st);
                    StartListener(st);
                }
            }

            // 懒加载同步 L2 sing-box 扩展引擎：仅启动被活跃席位（主节点或前置中转）引用的 L2 节点
            if (_connector.Sidecar != null)
            {
                var neededL2Ids = seats
                    .Where(s => s.Enabled)
                    .SelectMany(s => new[] { s.BoundNodeId, s.RelayNodeId, s.FallbackNodeId })
                    .Where(id => !string.IsNullOrWhiteSpace(id))
                    .ToHashSet(StringComparer.Ordinal);
                var neededL2Nodes = _nodes
                    .Where(n => n.Enabled && n.RequiresSidecarEngine && neededL2Ids.Contains(n.Id))
                    .ToList();
                if (!_connector.Sidecar.EnsureNodesReady(
                    neededL2Nodes,
                    _connector.NicManager.GetLockedAdapter()?.Name,
                    isolation,
                    out string? sidecarErr) && !string.IsNullOrWhiteSpace(sidecarErr))
                {
                    HubEventLogger.Default.Error("ENGINE", sidecarErr);
                }
            }
        }
    }

    /// <summary>
    /// 获取某个已监听席位的实际绑定端口（传入 0 动态端口测试时很有用）
    /// </summary>
    public int? GetBoundPort(string seatId)
    {
        if (_seats.TryGetValue(seatId, out var st) && st.Listener?.LocalEndpoint is IPEndPoint ep)
            return ep.Port;
        return null;
    }

    public List<SeatTrafficSnapshot> GetTrafficSnapshots()
    {
        List<ProxyNode> nodesSnapshot;
        lock (_configLock) nodesSnapshot = _nodes.ToList();

        var result = new List<SeatTrafficSnapshot>();
        foreach (var st in _seats.Values.OrderBy(x => x.Seat.LocalPort))
        {
            var bound = nodesSnapshot.FirstOrDefault(n => n.Id == st.Seat.BoundNodeId);
            result.Add(new SeatTrafficSnapshot
            {
                SeatId = st.Seat.Id,
                AppName = st.Seat.Name,
                LocalPort = st.Listener?.LocalEndpoint is IPEndPoint ep ? ep.Port : st.Seat.LocalPort,
                BoundNodeName = bound?.Name ?? "未绑定线路",
                EffectiveNodeName = st.LastEffectiveNodeName,
                ExitIp = bound?.ExitIp ?? "—",
                ActiveConnections = Interlocked.Read(ref st.ActiveConnections),
                TotalConnections = Interlocked.Read(ref st.TotalConnections),
                BytesTx = Interlocked.Read(ref st.BytesTx),
                BytesRx = Interlocked.Read(ref st.BytesRx),
                BytesTxPerSec = Interlocked.Read(ref st.BytesTxPerSec),
                BytesRxPerSec = Interlocked.Read(ref st.BytesRxPerSec),
                SniRecoveredCount = Interlocked.Read(ref st.SniRecoveredCount),
                KillSwitchBlockedCount = Interlocked.Read(ref st.KillSwitchBlockedCount),
                Ipv6BlockedCount = Interlocked.Read(ref st.Ipv6BlockedCount)
            });
        }
        return result;
    }

    /// <summary>
    /// 查询指定席位（或全部席位）近期穿透连接审计摘要（仅含域名/端口/路由与流量字节，零请求正文）
    /// </summary>
    public List<RecentConnectionEntry> GetRecentConnections(string? seatId = null, int limit = 20)
    {
        int cap = Math.Clamp(limit, 1, 50);
        var items = new List<RecentConnectionEntry>();
        foreach (var st in _seats.Values)
        {
            if (!string.IsNullOrWhiteSpace(seatId) && !st.Seat.Id.Equals(seatId, StringComparison.OrdinalIgnoreCase))
                continue;
            lock (st.ConnLogLock)
            {
                items.AddRange(st.RecentConnections);
            }
        }
        return items
            .OrderByDescending(x => x.Timestamp)
            .Take(cap)
            .ToList();
    }

    private static void RecordConnection(
        SeatListenerState st,
        string targetHost,
        int targetPort,
        bool sniRecovered,
        string routeSummary,
        long bytesTx,
        long bytesRx,
        long durationMs,
        string outcome)
    {
        var entry = new RecentConnectionEntry
        {
            Timestamp = DateTimeOffset.Now,
            SeatId = st.Seat.Id,
            TargetHost = targetHost,
            TargetPort = targetPort,
            SniRecovered = sniRecovered,
            RouteSummary = routeSummary,
            BytesTx = bytesTx,
            BytesRx = bytesRx,
            DurationMs = Math.Max(0, durationMs),
            Outcome = outcome
        };

        lock (st.ConnLogLock)
        {
            st.RecentConnections.AddFirst(entry);
            while (st.RecentConnections.Count > 20)
                st.RecentConnections.RemoveLast();
        }
    }

    /// <summary>
    /// 计算各个席位的实时上下行速率（字节/秒），默认由每秒后台采样器自动触发，也可由单元测试显式驱动
    /// </summary>
    public void SampleThroughputRates()
    {
        long nowTs = Stopwatch.GetTimestamp();
        foreach (var st in _seats.Values)
        {
            long prevTs = Interlocked.Read(ref st.LastSampleTimestamp);
            double elapsedSec = (nowTs - prevTs) / (double)Stopwatch.Frequency;
            if (elapsedSec < 0.05) continue;

            long curTx = Interlocked.Read(ref st.BytesTx);
            long curRx = Interlocked.Read(ref st.BytesRx);
            long prevTx = Interlocked.Exchange(ref st.LastSampleBytesTx, curTx);
            long prevRx = Interlocked.Exchange(ref st.LastSampleBytesRx, curRx);
            Interlocked.Exchange(ref st.LastSampleTimestamp, nowTs);

            long deltaTx = Math.Max(0, curTx - prevTx);
            long deltaRx = Math.Max(0, curRx - prevRx);
            Interlocked.Exchange(ref st.BytesTxPerSec, (long)Math.Round(deltaTx / elapsedSec));
            Interlocked.Exchange(ref st.BytesRxPerSec, (long)Math.Round(deltaRx / elapsedSec));
        }
    }

    private async Task RunRateSamplerLoopAsync(CancellationToken ct)
    {
        using var timer = new PeriodicTimer(TimeSpan.FromSeconds(1));
        try
        {
            while (await timer.WaitForNextTickAsync(ct))
            {
                SampleThroughputRates();
            }
        }
        catch (OperationCanceledException)
        {
            // 正常停止
        }
    }

    private bool IsIpv6Enabled()
    {
        lock (_configLock) return _isolation.EnableIpv6;
    }

    private void StartListener(SeatListenerState st)
    {
        if (_disposed) return;
        var listener = new TcpListener(IPAddress.Loopback, st.Seat.LocalPort == 0 ? 0 : st.Seat.LocalPort);
        if (OperatingSystem.IsWindows())
        {
            // Windows 严禁使用 SO_REUSEADDR（允许同机其他进程劫持同一环回端口且绕过端口冲突检测）
            listener.ExclusiveAddressUse = true;
        }
        else
        {
            listener.Server.SetSocketOption(SocketOptionLevel.Socket, SocketOptionName.ReuseAddress, true);
        }
        try
        {
            listener.Start();
        }
        catch (SocketException ex)
        {
            try { listener.Stop(); } catch { }
            st.Listener = null;
            st.ListenerV6 = null;
            st.BoundConfigPort = -1;
            HubEventLogger.Default.Error("PROXY", $"席位「{st.Seat.Name}」(:{st.Seat.LocalPort}) 监听失败（端口可能已被占用），已隔离跳过：{ex.Message}");
            return;
        }

        var cts = new CancellationTokenSource();
        st.Listener = listener;
        st.BoundConfigPort = st.Seat.LocalPort;
        st.BoundIpv6 = _isolation.EnableIpv6;
        st.Cts = cts;

        _ = Task.Run(() => AcceptLoopAsync(st, listener, cts.Token), cts.Token);

        // 开启 IPv6 开关时同步在 [::1] 环回启动双栈伴随监听（绝不暴露到局域网）
        if (_isolation.EnableIpv6 && Socket.OSSupportsIPv6)
        {
            try
            {
                int boundPort = ((IPEndPoint)listener.LocalEndpoint).Port;
                var listenerV6 = new TcpListener(IPAddress.IPv6Loopback, boundPort);
                if (OperatingSystem.IsWindows())
                {
                    listenerV6.ExclusiveAddressUse = true;
                }
                else
                {
                    listenerV6.Server.SetSocketOption(SocketOptionLevel.Socket, SocketOptionName.ReuseAddress, true);
                }
                listenerV6.Start();
                st.ListenerV6 = listenerV6;
                _ = Task.Run(() => AcceptLoopAsync(st, listenerV6, cts.Token), cts.Token);
            }
            catch
            {
                // 若系统禁用了 IPv6 环回，则优雅降级仅保留 127.0.0.1 监听
                st.ListenerV6 = null;
            }
        }
    }

    private static void StopListener(SeatListenerState st)
    {
        var oldCts = st.Cts;
        st.Cts = null;
        try { oldCts?.Cancel(); } catch { }
        try { st.Listener?.Stop(); } catch { }
        try { st.ListenerV6?.Stop(); } catch { }
        st.Listener = null;
        st.ListenerV6 = null;
        st.BoundConfigPort = -1;
        // 延迟释放旧 Cts，防止 AcceptLoop 并发访问已释放令牌抛出 ObjectDisposedException
        if (oldCts != null)
        {
            _ = Task.Delay(TimeSpan.FromSeconds(2)).ContinueWith(_ =>
            {
                try { oldCts.Dispose(); } catch { }
            }, TaskScheduler.Default);
        }
    }

    private async Task AcceptLoopAsync(SeatListenerState st, TcpListener listener, CancellationToken ct)
    {
        while (!ct.IsCancellationRequested)
        {
            TcpClient client;
            try
            {
                client = await listener.AcceptTcpClientAsync(ct);
            }
            catch
            {
                break;
            }

            _ = Task.Run(() => HandleClientAsync(st, client, ct), ct);
        }
    }

    private async Task HandleClientAsync(SeatListenerState st, TcpClient client, CancellationToken ct)
    {
        Interlocked.Increment(ref st.ActiveConnections);
        Interlocked.Increment(ref st.TotalConnections);
        using (client)
        {
            client.NoDelay = true;
            try
            {
                using var clientStream = client.GetStream();
                byte[] firstByte = new byte[1];
                int n;
                using var handshakeCts = CancellationTokenSource.CreateLinkedTokenSource(ct);
                handshakeCts.CancelAfter(TimeSpan.FromSeconds(15));
                CancellationToken hsCt = handshakeCts.Token;

                n = await clientStream.ReadAsync(firstByte, hsCt);
                if (n <= 0) return;

                if (firstByte[0] == 0x05)
                {
                    await HandleSocks5ClientAsync(st, clientStream, hsCt, ct);
                }
                else if (firstByte[0] == 0x04)
                {
                    await HandleSocks4ClientAsync(st, clientStream, hsCt, ct);
                }
                else
                {
                    await HandleHttpClientAsync(st, clientStream, firstByte[0], hsCt, ct);
                }
            }
            catch
            {
                // 客户端主动断开或连接超时
            }
            finally
            {
                Interlocked.Decrement(ref st.ActiveConnections);
            }
        }
    }

    private async Task HandleSocks5ClientAsync(SeatListenerState st, NetworkStream clientStream, CancellationToken hsCt, CancellationToken ct)
    {
        byte[] nMethodsBuf = new byte[1];
        await UpstreamConnector.ReadExactAsync(clientStream, nMethodsBuf, hsCt);
        byte[] methods = new byte[nMethodsBuf[0]];
        await UpstreamConnector.ReadExactAsync(clientStream, methods, hsCt);

        // 本地端口免认证返回 0x00
        await clientStream.WriteAsync(new byte[] { 0x05, 0x00 }, hsCt);
        await clientStream.FlushAsync(hsCt);

        byte[] reqHdr = new byte[4];
        await UpstreamConnector.ReadExactAsync(clientStream, reqHdr, hsCt);
        if (reqHdr[0] != 0x05 || reqHdr[1] != 0x01)
        {
            await clientStream.WriteAsync(new byte[] { 0x05, 0x07, 0x00, 0x01, 0, 0, 0, 0, 0, 0 }, hsCt);
            return;
        }

        string targetHost;
        switch (reqHdr[3])
        {
            case 0x01:
                byte[] ipv4 = new byte[4];
                await UpstreamConnector.ReadExactAsync(clientStream, ipv4, hsCt);
                targetHost = new IPAddress(ipv4).ToString();
                break;
            case 0x03:
                byte[] lenB = new byte[1];
                await UpstreamConnector.ReadExactAsync(clientStream, lenB, hsCt);
                byte[] dom = new byte[lenB[0]];
                await UpstreamConnector.ReadExactAsync(clientStream, dom, hsCt);
                targetHost = Encoding.ASCII.GetString(dom);
                break;
            case 0x04:
                byte[] ipv6 = new byte[16];
                await UpstreamConnector.ReadExactAsync(clientStream, ipv6, hsCt);
                targetHost = new IPAddress(ipv6).ToString();
                break;
            default:
                await clientStream.WriteAsync(new byte[] { 0x05, 0x08, 0x00, 0x01, 0, 0, 0, 0, 0, 0 }, hsCt);
                return;
        }

        byte[] portBuf = new byte[2];
        await UpstreamConnector.ReadExactAsync(clientStream, portBuf, hsCt);
        int targetPort = BinaryPrimitives.ReadUInt16BigEndian(portBuf);

        // IPv6 关闭时快速拒绝 IPv6 目标，避免 Happy Eyeballs 长时间等待或回退泄漏
        if (!IsIpv6Enabled() && (reqHdr[3] == 0x04 || UpstreamConnector.IsIpv6Literal(targetHost)))
        {
            Interlocked.Increment(ref st.Ipv6BlockedCount);
            RecordConnection(st, targetHost, targetPort, false, "IPv6 策略拦截", 0, 0, 0, "BLOCKED_IPV6");
            await clientStream.WriteAsync(new byte[] { 0x05, 0x08, 0x00, 0x01, 0, 0, 0, 0, 0, 0 }, ct);
            await clientStream.FlushAsync(ct);
            return;
        }

        // 若命中 Fake-IP 段且开启 SNI 还原：先回复 SOCKS5 成功并预读首包以提取 SNI 真实域名
        byte[]? initialPayload = null;
        if (_isolation.TlsSniRecoveryEnabled && TlsSniInspector.IsFakeIp(targetHost))
        {
            await clientStream.WriteAsync(new byte[] { 0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0 }, ct);
            await clientStream.FlushAsync(ct);

            var swSni = Stopwatch.StartNew();
            string beforeSni = targetHost;
            (targetHost, initialPayload) = await TryRecoverSniFromInitialPacketAsync(st, clientStream, targetHost, ct);
            bool sniRecovered = !targetHost.Equals(beforeSni, StringComparison.OrdinalIgnoreCase);
            var dialRes = await DialUpstreamOrBlockWithMetaAsync(st, targetHost, targetPort, sniRecovered, ct);
            using var upstream = dialRes.Stream;
            if (upstream == null)
            {
                swSni.Stop();
                RecordConnection(st, targetHost, targetPort, sniRecovered, dialRes.RouteSummary, 0, 0, swSni.ElapsedMilliseconds, dialRes.Outcome);
                return;
            }

            long tx = 0;
            if (initialPayload is { Length: > 0 })
            {
                await upstream.WriteAsync(initialPayload, ct);
                await upstream.FlushAsync(ct);
                Interlocked.Add(ref st.BytesTx, initialPayload.Length);
                tx += initialPayload.Length;
            }
            var (pTx, pRx) = await PumpBidirectionalAsync(st, clientStream, upstream, ct);
            swSni.Stop();
            RecordConnection(st, targetHost, targetPort, sniRecovered, dialRes.RouteSummary, tx + pTx, pRx, swSni.ElapsedMilliseconds, "OK");
            return;
        }

        var sw = Stopwatch.StartNew();
        var directRes = await DialUpstreamOrBlockWithMetaAsync(st, targetHost, targetPort, false, ct);
        using var directUpstream = directRes.Stream;
        if (directUpstream == null)
        {
            sw.Stop();
            RecordConnection(st, targetHost, targetPort, false, directRes.RouteSummary, 0, 0, sw.ElapsedMilliseconds, directRes.Outcome);
            await clientStream.WriteAsync(new byte[] { 0x05, 0x05, 0x00, 0x01, 0, 0, 0, 0, 0, 0 }, ct);
            return;
        }

        await clientStream.WriteAsync(new byte[] { 0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0 }, ct);
        await clientStream.FlushAsync(ct);
        var (dTx, dRx) = await PumpBidirectionalAsync(st, clientStream, directUpstream, ct);
        sw.Stop();
        RecordConnection(st, targetHost, targetPort, false, directRes.RouteSummary, dTx, dRx, sw.ElapsedMilliseconds, "OK");
    }

    private async Task HandleSocks4ClientAsync(SeatListenerState st, NetworkStream clientStream, CancellationToken hsCt, CancellationToken ct)
    {
        byte[] hdr = new byte[7]; // cmd(1) + port(2) + ip(4)
        await UpstreamConnector.ReadExactAsync(clientStream, hdr, hsCt);
        if (hdr[0] != 0x01)
        {
            await clientStream.WriteAsync(new byte[] { 0x00, 0x5B, 0, 0, 0, 0, 0, 0 }, hsCt);
            return;
        }

        int port = BinaryPrimitives.ReadUInt16BigEndian(hdr.AsSpan(1, 2));
        bool isSocks4a = hdr[3] == 0 && hdr[4] == 0 && hdr[5] == 0 && hdr[6] != 0;
        _ = await ReadNullTerminatedAsciiAsync(clientStream, hsCt); // userid

        string targetHost = isSocks4a
            ? await ReadNullTerminatedAsciiAsync(clientStream, hsCt)
            : new IPAddress(hdr.AsSpan(3, 4)).ToString();

        if (!IsIpv6Enabled() && UpstreamConnector.IsIpv6Literal(targetHost))
        {
            Interlocked.Increment(ref st.Ipv6BlockedCount);
            RecordConnection(st, targetHost, port, false, "IPv6 策略拦截", 0, 0, 0, "BLOCKED_IPV6");
            await clientStream.WriteAsync(new byte[] { 0x00, 0x5B, 0, 0, 0, 0, 0, 0 }, ct);
            return;
        }

        if (_isolation.TlsSniRecoveryEnabled && TlsSniInspector.IsFakeIp(targetHost))
        {
            await clientStream.WriteAsync(new byte[] { 0x00, 0x5A, 0, 0, 0, 0, 0, 0 }, ct);
            await clientStream.FlushAsync(ct);

            var swSni = Stopwatch.StartNew();
            string beforeSni = targetHost;
            (targetHost, byte[]? initialPayload) = await TryRecoverSniFromInitialPacketAsync(st, clientStream, targetHost, ct);
            bool sniRecovered = !targetHost.Equals(beforeSni, StringComparison.OrdinalIgnoreCase);
            var sniRes = await DialUpstreamOrBlockWithMetaAsync(st, targetHost, port, sniRecovered, ct);
            using var sniUpstream = sniRes.Stream;
            if (sniUpstream == null)
            {
                swSni.Stop();
                RecordConnection(st, targetHost, port, sniRecovered, sniRes.RouteSummary, 0, 0, swSni.ElapsedMilliseconds, sniRes.Outcome);
                return;
            }
            long preTx = 0;
            if (initialPayload is { Length: > 0 })
            {
                await sniUpstream.WriteAsync(initialPayload, ct);
                await sniUpstream.FlushAsync(ct);
                Interlocked.Add(ref st.BytesTx, initialPayload.Length);
                preTx += initialPayload.Length;
            }
            var (pTx, pRx) = await PumpBidirectionalAsync(st, clientStream, sniUpstream, ct);
            swSni.Stop();
            RecordConnection(st, targetHost, port, sniRecovered, sniRes.RouteSummary, preTx + pTx, pRx, swSni.ElapsedMilliseconds, "OK");
            return;
        }

        var sw = Stopwatch.StartNew();
        var dialRes = await DialUpstreamOrBlockWithMetaAsync(st, targetHost, port, false, ct);
        using var upstream = dialRes.Stream;
        if (upstream == null)
        {
            sw.Stop();
            RecordConnection(st, targetHost, port, false, dialRes.RouteSummary, 0, 0, sw.ElapsedMilliseconds, dialRes.Outcome);
            await clientStream.WriteAsync(new byte[] { 0x00, 0x5B, 0, 0, 0, 0, 0, 0 }, ct);
            return;
        }

        await clientStream.WriteAsync(new byte[] { 0x00, 0x5A, 0, 0, 0, 0, 0, 0 }, ct);
        await clientStream.FlushAsync(ct);
        var (tx, rx) = await PumpBidirectionalAsync(st, clientStream, upstream, ct);
        sw.Stop();
        RecordConnection(st, targetHost, port, false, dialRes.RouteSummary, tx, rx, sw.ElapsedMilliseconds, "OK");
    }

    private async Task HandleHttpClientAsync(SeatListenerState st, NetworkStream clientStream, byte firstByte, CancellationToken hsCt, CancellationToken ct)
    {
        byte[] readBuf = ArrayPool<byte>.Shared.Rent(4096);
        string rawHeaders;
        ReadOnlyMemory<byte> extraBody = ReadOnlyMemory<byte>.Empty;
        byte[]? extraCopy = null;

        try
        {
            readBuf[0] = firstByte;
            int total = 1;
            int headerEnd = -1;

            while (total < 32768)
            {
                headerEnd = FindHttpHeaderEnd(readBuf.AsSpan(0, total));
                if (headerEnd >= 0) break;

                if (total >= readBuf.Length)
                {
                    byte[] grown = ArrayPool<byte>.Shared.Rent(Math.Min(32768, readBuf.Length * 2));
                    readBuf.AsSpan(0, total).CopyTo(grown);
                    ArrayPool<byte>.Shared.Return(readBuf);
                    readBuf = grown;
                }

                int n = await clientStream.ReadAsync(readBuf.AsMemory(total, readBuf.Length - total), hsCt);
                if (n <= 0) return;
                total += n;
            }

            if (headerEnd < 0) return;
            rawHeaders = Encoding.ASCII.GetString(readBuf.AsSpan(0, headerEnd));
            int remain = total - headerEnd;
            if (remain > 0)
            {
                extraCopy = readBuf.AsSpan(headerEnd, remain).ToArray();
                extraBody = extraCopy;
            }
        }
        finally
        {
            ArrayPool<byte>.Shared.Return(readBuf);
        }
        int firstCrLf = rawHeaders.IndexOf("\r\n", StringComparison.Ordinal);
        if (firstCrLf <= 0) return;

        string requestLine = rawHeaders[..firstCrLf];
        string[] parts = requestLine.Split(' ', StringSplitOptions.RemoveEmptyEntries);
        if (parts.Length < 3) return;

        string method = parts[0].ToUpperInvariant();
        string target = parts[1];

        if (method == "CONNECT")
        {
            (string host, int port) = ParseHostPort(target, 443);

            if (!IsIpv6Enabled() && UpstreamConnector.IsIpv6Literal(host))
            {
                Interlocked.Increment(ref st.Ipv6BlockedCount);
                RecordConnection(st, host, port, false, "IPv6 策略拦截", 0, 0, 0, "BLOCKED_IPV6");
                await clientStream.WriteAsync("HTTP/1.1 502 Bad Gateway (IPv6 Disabled)\r\n\r\n"u8.ToArray(), ct);
                await clientStream.FlushAsync(ct);
                return;
            }

            if (_isolation.TlsSniRecoveryEnabled && TlsSniInspector.IsFakeIp(host))
            {
                await clientStream.WriteAsync("HTTP/1.1 200 Connection Established\r\n\r\n"u8.ToArray(), ct);
                await clientStream.FlushAsync(ct);

                var swSni = Stopwatch.StartNew();
                string beforeSni = host;
                (host, byte[]? initialPayload) = await TryRecoverSniFromInitialPacketAsync(st, clientStream, host, ct);
                bool sniRecovered = !host.Equals(beforeSni, StringComparison.OrdinalIgnoreCase);
                var dialRes = await DialUpstreamOrBlockWithMetaAsync(st, host, port, sniRecovered, ct);
                using var upstreamSni = dialRes.Stream;
                if (upstreamSni == null)
                {
                    swSni.Stop();
                    RecordConnection(st, host, port, sniRecovered, dialRes.RouteSummary, 0, 0, swSni.ElapsedMilliseconds, dialRes.Outcome);
                    return;
                }

                long tx = 0;
                if (initialPayload is { Length: > 0 })
                {
                    await upstreamSni.WriteAsync(initialPayload, ct);
                    await upstreamSni.FlushAsync(ct);
                    Interlocked.Add(ref st.BytesTx, initialPayload.Length);
                    tx += initialPayload.Length;
                }
                var (pTx, pRx) = await PumpBidirectionalAsync(st, clientStream, upstreamSni, ct);
                swSni.Stop();
                RecordConnection(st, host, port, sniRecovered, dialRes.RouteSummary, tx + pTx, pRx, swSni.ElapsedMilliseconds, "OK");
                return;
            }

            var sw = Stopwatch.StartNew();
            var dialResDirect = await DialUpstreamOrBlockWithMetaAsync(st, host, port, false, ct);
            using var upstream = dialResDirect.Stream;
            if (upstream == null)
            {
                sw.Stop();
                RecordConnection(st, host, port, false, dialResDirect.RouteSummary, 0, 0, sw.ElapsedMilliseconds, dialResDirect.Outcome);
                await clientStream.WriteAsync("HTTP/1.1 502 Bad Gateway (Kill Switch Blocked)\r\n\r\n"u8.ToArray(), ct);
                return;
            }

            await clientStream.WriteAsync("HTTP/1.1 200 Connection Established\r\n\r\n"u8.ToArray(), ct);
            await clientStream.FlushAsync(ct);
            var (cTx, cRx) = await PumpBidirectionalAsync(st, clientStream, upstream, ct);
            sw.Stop();
            RecordConnection(st, host, port, false, dialResDirect.RouteSummary, cTx, cRx, sw.ElapsedMilliseconds, "OK");
        }
        else
        {
            // 普通明文 HTTP 代理请求（如 http://example.com/path）
            if (!Uri.TryCreate(target, UriKind.Absolute, out var uri))
                return;

            string host = uri.Host.Trim('[', ']');
            int port = uri.Port > 0 ? uri.Port : 80;

            if (!IsIpv6Enabled() && UpstreamConnector.IsIpv6Literal(host))
            {
                Interlocked.Increment(ref st.Ipv6BlockedCount);
                RecordConnection(st, host, port, false, "IPv6 策略拦截", 0, 0, 0, "BLOCKED_IPV6");
                await clientStream.WriteAsync("HTTP/1.1 502 Bad Gateway (IPv6 Disabled)\r\n\r\n"u8.ToArray(), ct);
                await clientStream.FlushAsync(ct);
                return;
            }

            var sw = Stopwatch.StartNew();
            var dialResPlain = await DialUpstreamOrBlockWithMetaAsync(st, host, port, false, ct);
            using var upstream = dialResPlain.Stream;
            if (upstream == null)
            {
                sw.Stop();
                RecordConnection(st, host, port, false, dialResPlain.RouteSummary, 0, 0, sw.ElapsedMilliseconds, dialResPlain.Outcome);
                await clientStream.WriteAsync("HTTP/1.1 502 Bad Gateway (Kill Switch Blocked)\r\n\r\n"u8.ToArray(), ct);
                return;
            }

            string rewritten = RewriteHttpProxyHeader(rawHeaders, uri);
            byte[] headerBytes = Encoding.ASCII.GetBytes(rewritten);
            await upstream.WriteAsync(headerBytes, ct);
            long preTx = headerBytes.Length;
            if (!extraBody.IsEmpty)
            {
                await upstream.WriteAsync(extraBody, ct);
                preTx += extraBody.Length;
            }
            await upstream.FlushAsync(ct);
            Interlocked.Add(ref st.BytesTx, preTx);
            var (pTx, pRx) = await PumpBidirectionalAsync(st, clientStream, upstream, ct);
            sw.Stop();
            RecordConnection(st, host, port, false, dialResPlain.RouteSummary, preTx + pTx, pRx, sw.ElapsedMilliseconds, "OK");
        }
    }

    private async Task<(string Host, byte[]? InitialPayload)> TryRecoverSniFromInitialPacketAsync(
        SeatListenerState st,
        NetworkStream clientStream,
        string originalHost,
        CancellationToken ct)
    {
        const int MaxPeekBytes = 16384;
        var ms = new MemoryStream(4096);
        var buf = new byte[4096];
        using var peekCts = CancellationTokenSource.CreateLinkedTokenSource(ct);
        peekCts.CancelAfter(TimeSpan.FromMilliseconds(600));
        try
        {
            // 兼容 TLS 1.3 后量子密钥共享 (ML-KEM) 导致的超大 ClientHello 分包：最多累积读取 4 包 / 16KB
            for (int round = 0; round < 4 && ms.Length < MaxPeekBytes; round++)
            {
                int toRead = (int)Math.Min(buf.Length, MaxPeekBytes - ms.Length);
                int read = await clientStream.ReadAsync(buf.AsMemory(0, toRead), peekCts.Token);
                if (read <= 0) break;
                ms.Write(buf, 0, read);

                byte[] snapshot = ms.ToArray();
                if (TlsSniInspector.TryExtractSni(snapshot, out string? sni) && !string.IsNullOrWhiteSpace(sni))
                {
                    Interlocked.Increment(ref st.SniRecoveredCount);
                    return (sni!, snapshot);
                }

                // 若首字节不是 TLS Handshake (0x16) 或完整记录已收齐，则无需继续等待下一包
                if (snapshot[0] != 0x16)
                    return (originalHost, snapshot);
                if (snapshot.Length >= 5)
                {
                    int expectedRecordEnd = 5 + BinaryPrimitives.ReadUInt16BigEndian(snapshot.AsSpan(3, 2));
                    if (snapshot.Length >= expectedRecordEnd)
                        return (originalHost, snapshot);
                }
            }
            return (originalHost, ms.Length > 0 ? ms.ToArray() : null);
        }
        catch (OperationCanceledException)
        {
            return (originalHost, ms.Length > 0 ? ms.ToArray() : null);
        }
    }

    private sealed record DialResult(Stream? Stream, string RouteSummary, string Outcome);

    private async Task<DialResult> DialUpstreamOrBlockWithMetaAsync(
        SeatListenerState st,
        string targetHost,
        int targetPort,
        bool sniRecovered,
        CancellationToken ct)
    {
        List<ProxyNode> candidateNodes;
        ProxyNode? relayNode;
        IsolationSettings iso;
        AppSeat seat = st.Seat;
        bool killSwitch = seat.KillSwitchEnabled || _isolation.GlobalKillSwitch;

        lock (_configLock)
        {
            iso = _isolation;
            relayNode = string.IsNullOrWhiteSpace(seat.RelayNodeId)
                ? null
                : _nodes.FirstOrDefault(n => n.Id == seat.RelayNodeId && n.Enabled);
            var primary = _nodes.FirstOrDefault(n => n.Id == seat.BoundNodeId && n.Enabled);
            var explicitFallback = !string.IsNullOrWhiteSpace(seat.FallbackNodeId)
                ? _nodes.FirstOrDefault(n => n.Id == seat.FallbackNodeId && n.Enabled)
                : null;
            candidateNodes = new List<ProxyNode>();
            if (primary != null) candidateNodes.Add(primary);
            if (explicitFallback != null && candidateNodes.All(x => x.Id != explicitFallback.Id))
                candidateNodes.Add(explicitFallback);
            if (seat.AllowSameGroupFailover && primary != null)
            {
                candidateNodes.AddRange(_nodes.Where(n =>
                    candidateNodes.All(x => x.Id != n.Id) &&
                    n.Enabled &&
                    n.Group == primary.Group &&
                    n.Status != "offline"));
            }
        }

        if (candidateNodes.Count == 0)
        {
            if (killSwitch)
            {
                Interlocked.Increment(ref st.KillSwitchBlockedCount);
                HubEventLogger.Default.Warn("PROXY", $"{seat.Name} 无可用绑定线路，触发熔断阻断：{targetHost}:{targetPort}");
                return new DialResult(null, "熔断锁阻断 (无可用线路)", "KILLSWITCH");
            }
            var phy = await _connector.ConnectDirectPhysicalAsync(targetHost, targetPort, iso, ct);
            st.LastEffectiveNodeName = "物理网卡直出";
            return new DialResult(phy, "物理网卡直出", "OK");
        }

        bool sawUnapprovedTls = false;
        string? lastDialError = null;
        var boundedCandidates = candidateNodes.Take(3).ToList();
        bool hasBackup = boundedCandidates.Count > 1;
        foreach (var node in boundedCandidates)
        {
            if (node.AllowInsecure && !node.InsecureApproved)
            {
                sawUnapprovedTls = true;
                continue;
            }

            bool useRelay = relayNode != null && relayNode.Id != node.Id;
            if (useRelay && relayNode!.AllowInsecure && !relayNode.InsecureApproved)
            {
                sawUnapprovedTls = true;
                lastDialError = $"前置中转「{relayNode.Name}」跳过 TLS 证书校验尚未批准";
                continue;
            }

            try
            {
                using var candidateCts = hasBackup
                    ? CancellationTokenSource.CreateLinkedTokenSource(ct)
                    : null;
                candidateCts?.CancelAfter(TimeSpan.FromSeconds(useRelay ? 10 : 6));
                CancellationToken dialCt = candidateCts?.Token ?? ct;

                if (useRelay)
                {
                    var chainStream = await _connector.ConnectChainAsync(relayNode, node, targetHost, targetPort, iso, dialCt);
                    st.LastEffectiveNodeName = $"{relayNode!.Name} → {node.Name}";
                    return new DialResult(chainStream, st.LastEffectiveNodeName, "OK");
                }
                var stream = await _connector.ConnectViaNodeAsync(node, targetHost, targetPort, iso, dialCt);
                st.LastEffectiveNodeName = node.Name;
                return new DialResult(stream, node.Name, "OK");
            }
            catch (Exception ex)
            {
                lastDialError = ex.Message;
                if (ct.IsCancellationRequested) break;
                // 尝试显式备用或同组下一备用节点
            }
        }

        // 未获人工批准的跳过 TLS 证书校验节点一律阻断，绝不允许因未开熔断锁而静默降级直连暴露物理 IP
        if (sawUnapprovedTls)
        {
            Interlocked.Increment(ref st.KillSwitchBlockedCount);
            HubEventLogger.Default.Warn("PROXY", $"{seat.Name} 节点跳过证书校验未获批准，已阻止连接：{targetHost}:{targetPort}");
            return new DialResult(null, "未批准跳过 TLS 证书校验", "UNAPPROVED_TLS");
        }

        // 所有绑定专线失败：执行 Fail-Close 熔断锁，绝不回退直连或 Clash
        if (killSwitch)
        {
            Interlocked.Increment(ref st.KillSwitchBlockedCount);
            string errNote = string.IsNullOrWhiteSpace(lastDialError) ? string.Empty : $"（{lastDialError}）";
            HubEventLogger.Default.Warn("PROXY", $"{seat.Name} 上游拨号失败，已执行 Fail-Close 熔断：{targetHost}:{targetPort}{errNote}");
            return new DialResult(null, "Fail-Close 熔断拦截", "KILLSWITCH");
        }

        var direct = await _connector.ConnectDirectPhysicalAsync(targetHost, targetPort, iso, ct);
        return new DialResult(direct, "物理直连兜底", "OK");
    }

    private static async Task<(long BytesTx, long BytesRx)> PumpBidirectionalAsync(SeatListenerState st, Stream client, Stream upstream, CancellationToken ct)
    {
        long sessionTx = 0;
        long sessionRx = 0;
        using var pumpCts = CancellationTokenSource.CreateLinkedTokenSource(ct);
        var tClientToUp = CopyWithCountAsync(client, upstream, bytes =>
        {
            Interlocked.Add(ref st.BytesTx, bytes);
            Interlocked.Add(ref sessionTx, bytes);
        }, halfCloseWriteOnEof: true, pumpCts.Token);
        var tUpToClient = CopyWithCountAsync(upstream, client, bytes =>
        {
            Interlocked.Add(ref st.BytesRx, bytes);
            Interlocked.Add(ref sessionRx, bytes);
        }, halfCloseWriteOnEof: true, pumpCts.Token);

        var firstDone = await Task.WhenAny(tClientToUp, tUpToClient);
        var remaining = firstDone == tClientToUp ? tUpToClient : tClientToUp;

        // 给另一方向保留短暂尾包排空窗口；超时后主动取消并等待双协程均彻底退出，杜绝释放后使用 (use-after-dispose)
        try
        {
            using var drainCts = CancellationTokenSource.CreateLinkedTokenSource(ct);
            await Task.WhenAny(remaining, Task.Delay(TimeSpan.FromSeconds(3), drainCts.Token));
            drainCts.Cancel();
        }
        catch { }

        if (!remaining.IsCompleted)
        {
            try { pumpCts.Cancel(); } catch { }
            try { await Task.WhenAny(remaining, Task.Delay(500)); } catch { }
        }
        try { await Task.WhenAll(tClientToUp, tUpToClient); } catch { }
        return (Interlocked.Read(ref sessionTx), Interlocked.Read(ref sessionRx));
    }

    private static async Task CopyWithCountAsync(
        Stream src,
        Stream dst,
        Action<long> onBytes,
        bool halfCloseWriteOnEof,
        CancellationToken ct)
    {
        byte[] buffer = ArrayPool<byte>.Shared.Rent(32768);
        bool needExplicitFlush = dst is not NetworkStream;
        try
        {
            while (true)
            {
                int n = await src.ReadAsync(buffer, ct);
                if (n <= 0)
                {
                    if (halfCloseWriteOnEof && dst is NetworkStream dstNet)
                    {
                        try { dstNet.Socket.Shutdown(SocketShutdown.Send); } catch { }
                    }
                    break;
                }
                await dst.WriteAsync(buffer.AsMemory(0, n), ct);
                if (needExplicitFlush)
                {
                    await dst.FlushAsync(ct);
                }
                onBytes(n);
            }
        }
        catch
        {
            // 对端关闭或取消
        }
        finally
        {
            ArrayPool<byte>.Shared.Return(buffer);
        }
    }

    private static int FindHttpHeaderEnd(ReadOnlySpan<byte> buf)
    {
        int idx = buf.IndexOf("\r\n\r\n"u8);
        return idx >= 0 ? idx + 4 : -1;
    }

    public static string RewriteHttpProxyHeader(string rawHeaders, Uri uri)
    {
        var lines = rawHeaders.Split("\r\n", StringSplitOptions.None);
        if (lines.Length == 0) return rawHeaders;

        var filtered = new List<string>(lines.Length + 1);
        var firstParts = lines[0].Split(' ', StringSplitOptions.RemoveEmptyEntries);
        filtered.Add(firstParts.Length >= 3
            ? $"{firstParts[0]} {uri.PathAndQuery} {firstParts[2]}"
            : lines[0]);

        for (int i = 1; i < lines.Length; i++)
        {
            string line = lines[i];
            if (string.IsNullOrEmpty(line))
                continue;
            if (line.StartsWith("Proxy-Connection:", StringComparison.OrdinalIgnoreCase)
                || line.StartsWith("Proxy-Authorization:", StringComparison.OrdinalIgnoreCase)
                || line.StartsWith("Connection:", StringComparison.OrdinalIgnoreCase))
            {
                continue;
            }
            filtered.Add(line);
        }

        // 明文 HTTP 代理首包后即进入双向透传，强制注入 Connection: close 防止复用连接后第二请求绝对 URI 被原样透传
        filtered.Add("Connection: close");
        filtered.Add(string.Empty);
        filtered.Add(string.Empty);
        return string.Join("\r\n", filtered);
    }

    private static (string Host, int Port) ParseHostPort(string target, int defaultPort)
    {
        if (target.StartsWith('['))
        {
            int endBracket = target.IndexOf(']');
            if (endBracket > 1)
            {
                string ip6 = target[1..endBracket];
                if (endBracket + 2 <= target.Length && int.TryParse(target[(endBracket + 2)..], out int p6))
                    return (ip6, p6);
                return (ip6, defaultPort);
            }
        }
        int colon = target.LastIndexOf(':');
        if (colon > 0 && int.TryParse(target[(colon + 1)..], out int port))
        {
            return (target[..colon], port);
        }
        return (target, defaultPort);
    }

    private static async Task<string> ReadNullTerminatedAsciiAsync(Stream stream, CancellationToken ct)
    {
        var ms = new MemoryStream(64);
        var b = new byte[1];
        while (ms.Length < 512)
        {
            int n = await stream.ReadAsync(b, ct);
            if (n <= 0 || b[0] == 0x00) break;
            ms.WriteByte(b[0]);
        }
        return Encoding.ASCII.GetString(ms.ToArray());
    }

    public void Dispose()
    {
        lock (_configLock)
        {
            if (_disposed) return;
            _disposed = true;
            try { _rateSamplerCts.Cancel(); } catch { }
            _rateSamplerCts.Dispose();
            foreach (var st in _seats.Values)
            {
                StopListener(st);
            }
            _seats.Clear();
        }
    }
}
