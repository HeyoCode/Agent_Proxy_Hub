using System.Buffers.Binary;
using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Text.Json.Nodes;
using AgentProxyHub.Core.Apps;
using AgentProxyHub.Core.Diagnostics;
using AgentProxyHub.Core.Models;
using AgentProxyHub.Core.Networking;
using AgentProxyHub.Core.Storage;
using AgentProxyHub.Core.Telemetry;
using Xunit;

namespace AgentProxyHub.Tests;

public class ProxyAndTelemetryTests
{
    [Fact]
    public void BatchImporter_ShouldParseMixedFormatsAndDeduplicate()
    {
        string raw = """
                     socks5://user1:pass1@38.154.227.14:1080#US-静态-01
                     http://user2:pass2@104.221.88.19:8080#US-HTTP-02
                     133.167.44.91:10808:agy:jp999#JP-NTT-03
                     socks5://user1:pass1@38.154.227.14:1080#重复节点
                     invalid-host-without-port
                     """;

        var result = ProxyNodeImporter.Parse(raw, ProxyProtocol.SOCKS5, "测试组");
        Assert.Equal(5, result.TotalLines);
        Assert.Equal(3, result.ValidCount);
        Assert.Equal(1, result.DuplicateCount);
        Assert.Equal(1, result.ErrorCount);
        Assert.Equal(ProxyProtocol.SOCKS5, result.Items[0].Node!.Protocol);
        Assert.Equal(ProxyProtocol.HTTP, result.Items[1].Node!.Protocol);
        Assert.Equal("agy", result.Items[2].Node!.Username);
    }

    [Fact]
    public void TlsSniInspector_ShouldIdentifyFakeIpAndExtractSni()
    {
        Assert.True(TlsSniInspector.IsFakeIp("198.18.0.12"));
        Assert.True(TlsSniInspector.IsFakeIp("198.19.255.1"));
        Assert.False(TlsSniInspector.IsFakeIp("38.154.227.14"));

        byte[] clientHello = BuildMinimalTlsClientHello("api.anthropic.com");
        bool ok = TlsSniInspector.TryExtractSni(clientHello, out string? sni);
        Assert.True(ok);
        Assert.Equal("api.anthropic.com", sni);
    }

    [Fact]
    public void PhysicalNicManager_ShouldEnumerateNicsAndFilterLoopback()
    {
        var mgr = new PhysicalNicManager();
        var adapters = mgr.GetAdapters();
        Assert.NotNull(adapters);
        Assert.DoesNotContain(adapters, a => a.Description.Contains("Loopback", StringComparison.OrdinalIgnoreCase) && !a.IsVirtualOrTunnel);
    }

    [Fact]
    public void SessionParsers_ShouldParseAntigravityClaudeAndCodexAndCalculateStats()
    {
        string tempRoot = Path.Combine(Path.GetTempPath(), "aph-test-" + Guid.NewGuid().ToString("N")[..8]);
        Directory.CreateDirectory(tempRoot);
        try
        {
            // 1. 构造 Antigravity 样本
            string agyDir = Path.Combine(tempRoot, ".gemini", "antigravity", "brain", "conv-1", ".system_generated", "logs");
            Directory.CreateDirectory(agyDir);
            File.WriteAllText(Path.Combine(agyDir, "transcript.jsonl"), """
                {"step_index":1,"type":"USER_INPUT","created_at":"2026-11-25T10:00:00Z"}
                {"step_index":2,"type":"PLANNER_RESPONSE","created_at":"2026-11-25T10:00:10Z","model":"gemini-2.5-pro","input_tokens":2000,"cache_read_tokens":8000,"output_tokens":500}
                """);

            // 2. 构造 Claude Code 流式去重样本（同 message.id 出现两条，应取终态最大值）
            string claudeDir = Path.Combine(tempRoot, ".claude", "projects", "demo");
            Directory.CreateDirectory(claudeDir);
            File.WriteAllText(Path.Combine(claudeDir, "sess1.jsonl"), """
                {"timestamp":"2026-11-25T10:01:00Z","message":{"id":"msg_01","model":"claude-sonnet-4-20250514","usage":{"input_tokens":100,"cache_creation_input_tokens":200,"cache_read_input_tokens":700,"output_tokens":10}}}
                {"timestamp":"2026-11-25T10:01:05Z","message":{"id":"msg_01","model":"claude-sonnet-4-20250514","usage":{"input_tokens":100,"cache_creation_input_tokens":200,"cache_read_input_tokens":700,"output_tokens":300}}}
                """);

            // 3. 构造 Codex 样本（注意 input_tokens 包含 cached_input_tokens，有效输入应扣减缓存；重复 total_tokens 应去重）
            string codexDir = Path.Combine(tempRoot, ".codex", "sessions", "2026");
            Directory.CreateDirectory(codexDir);
            File.WriteAllText(Path.Combine(codexDir, "rollout.jsonl"), """
                {"timestamp":"2026-11-25T10:02:00Z","type":"turn_context","payload":{"model":"gpt-5"}}
                {"timestamp":"2026-11-25T10:02:04Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":1500},"last_token_usage":{"input_tokens":1000,"cached_input_tokens":600,"cache_write_input_tokens":0,"output_tokens":500}}}}
                {"timestamp":"2026-11-25T10:02:04Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":1500},"last_token_usage":{"input_tokens":1000,"cached_input_tokens":600,"cache_write_input_tokens":0,"output_tokens":500}}}}
                """);

            var scanner = new SessionLogScanner(tempRoot);
            var pricing = new ModelPricingCatalog();
            var stats = new UsageStatsService(scanner, pricing);
            var sync = stats.SyncNow();

            Assert.Equal(3, sync.ScannedFiles);
            Assert.Equal(3, sync.ParsedEntries);

            var dash = stats.QueryDashboard("all", "all", "all", 1, 20, []);
            Assert.Equal(3, dash.TotalRequests);
            // 有效输入：2000 + 100 + (1000-600=400) = 2500
            Assert.Equal(2500, dash.EffectiveInputTokens);
            // 输出：500 + 300 + 500 = 1300
            Assert.Equal(1300, dash.OutputTokens);
            // 缓存读：8000 + 700 + 600 = 9300
            Assert.Equal(9300, dash.CacheReadTokens);
            // 缓存写：200
            Assert.Equal(200, dash.CacheWriteTokens);
            Assert.True(dash.TotalCostUsd > 0);
        }
        finally
        {
            Directory.Delete(tempRoot, recursive: true);
        }
    }

    [Fact]
    public async Task MixedProxyServer_ShouldForwardViaSocks5AndBlockOnKillSwitch()
    {
        // 1. 启动本地模拟目标回显服务器
        using var echoListener = new TcpListener(IPAddress.Loopback, 0);
        echoListener.Start();
        int echoPort = ((IPEndPoint)echoListener.LocalEndpoint).Port;
        _ = Task.Run(async () =>
        {
            while (true)
            {
                var c = await echoListener.AcceptTcpClientAsync();
                _ = Task.Run(async () =>
                {
                    using (c)
                    using (var s = c.GetStream())
                    {
                        var buf = new byte[128];
                        int n = await s.ReadAsync(buf);
                        if (n > 0) await s.WriteAsync(buf.AsMemory(0, n));
                    }
                });
            }
        });

        // 2. 启动本地带账密认证的模拟上游 SOCKS5 服务器
        using var upstreamSocks = new TcpListener(IPAddress.Loopback, 0);
        upstreamSocks.Start();
        int socksPort = ((IPEndPoint)upstreamSocks.LocalEndpoint).Port;
        _ = Task.Run(async () =>
        {
            while (true)
            {
                var c = await upstreamSocks.AcceptTcpClientAsync();
                _ = Task.Run(() => HandleMockSocks5Async(c, "u1", "p1"));
            }
        });

        var nicMgr = new PhysicalNicManager();
        var dns = new CleanDnsResolver(nicMgr);
        var connector = new UpstreamConnector(nicMgr, dns);
        using var server = new MixedProxyServer(connector);

        var node = new ProxyNode
        {
            Id = "test-socks",
            Name = "Mock-SOCKS5",
            Protocol = ProxyProtocol.SOCKS5,
            Host = "127.0.0.1",
            Port = socksPort,
            Username = "u1",
            Password = "p1",
            Enabled = true
        };

        var seat = new AppSeat
        {
            Id = "test-seat",
            Name = "TestApp",
            LocalPort = 0, // 自动分配空闲测试端口
            BoundNodeId = node.Id,
            Enabled = true,
            KillSwitchEnabled = true,
            AllowSameGroupFailover = false
        };

        var seatDirect = new AppSeat
        {
            Id = "broken-seat",
            Name = "BrokenApp",
            LocalPort = 0,
            BoundNodeId = "non-existent-node",
            Enabled = true,
            KillSwitchEnabled = true
        };

        // 分别启动两个端口测试
        int freePort1 = GetFreeTcpPort();
        int freePort2 = GetFreeTcpPort();
        seat.LocalPort = freePort1;
        seatDirect.LocalPort = freePort2;
        server.UpdateTopology([seat, seatDirect], [node], new IsolationSettings { GlobalKillSwitch = true });

        // 3. 客户端走 HTTP CONNECT 连入混合端口 -> 自动转入上游账密 SOCKS5 -> 连向回显服务器
        using (var client = new TcpClient())
        {
            await client.ConnectAsync(IPAddress.Loopback, freePort1);
            using var s = client.GetStream();
            byte[] connectReq = Encoding.ASCII.GetBytes($"CONNECT 127.0.0.1:{echoPort} HTTP/1.1\r\nHost: 127.0.0.1:{echoPort}\r\n\r\n");
            await s.WriteAsync(connectReq);

            var respBuf = new byte[256];
            int rn = await s.ReadAsync(respBuf);
            string respStr = Encoding.ASCII.GetString(respBuf, 0, rn);
            Assert.Contains("200 Connection Established", respStr);

            byte[] msg = Encoding.UTF8.GetBytes("hello-agent-proxy-hub");
            await s.WriteAsync(msg);
            var echoBuf = new byte[64];
            int en = await s.ReadAsync(echoBuf);
            Assert.Equal("hello-agent-proxy-hub", Encoding.UTF8.GetString(echoBuf, 0, en));
        }

        // 4. 验证熔断锁：未绑定可用节点时必须直接返回 502 拦截，绝不回退直连
        using (var blockedClient = new TcpClient())
        {
            await blockedClient.ConnectAsync(IPAddress.Loopback, freePort2);
            using var s = blockedClient.GetStream();
            byte[] connectReq = Encoding.ASCII.GetBytes($"CONNECT 127.0.0.1:{echoPort} HTTP/1.1\r\nHost: 127.0.0.1:{echoPort}\r\n\r\n");
            await s.WriteAsync(connectReq);
            var respBuf = new byte[256];
            int rn = await s.ReadAsync(respBuf);
            string respStr = Encoding.ASCII.GetString(respBuf, 0, rn);
            Assert.Contains("502", respStr);
        }

        var snaps = server.GetTrafficSnapshots();
        var s1 = snaps.First(x => x.SeatId == "test-seat");
        var s2 = snaps.First(x => x.SeatId == "broken-seat");
        Assert.True(s1.BytesTx > 0 && s1.BytesRx > 0);
        Assert.True(s2.KillSwitchBlockedCount >= 1);
    }

    [Fact]
    public void ProxyNodeImporter_ShouldParseBracketedIpv6Nodes()
    {
        string raw = """
                     socks5://u6:p6@[2001:db8::1]:1080#v6-socks
                     [2001:db8::2]:8080:u2:p2#v6-colon
                     [2001:db8::3]:9090#v6-plain
                     """;

        var result = ProxyNodeImporter.Parse(raw, ProxyProtocol.HTTP, "IPv6池");
        Assert.Equal(3, result.TotalLines);
        Assert.Equal(3, result.ValidCount);
        Assert.Equal("2001:db8::1", result.Items[0].Node!.Host);
        Assert.Equal(ProxyProtocol.SOCKS5, result.Items[0].Node!.Protocol);
        Assert.Equal("2001:db8::2", result.Items[1].Node!.Host);
        Assert.Equal("u2", result.Items[1].Node!.Username);
        Assert.Equal("2001:db8::3", result.Items[2].Node!.Host);
        Assert.Equal(9090, result.Items[2].Node!.Port);
    }

    [Fact]
    public async Task MixedProxyServer_ShouldEnforceIpv6Toggle()
    {
        var nicMgr = new PhysicalNicManager();
        var dns = new CleanDnsResolver(nicMgr);
        var connector = new UpstreamConnector(nicMgr, dns);
        using var server = new MixedProxyServer(connector);

        var directNode = new ProxyNode
        {
            Id = "direct-phy-test",
            Name = "Direct",
            Protocol = ProxyProtocol.DIRECT_PHYSICAL,
            Host = "physical-nic",
            Port = 0,
            Enabled = true
        };

        int proxyPort = GetFreeTcpPort();
        var seat = new AppSeat
        {
            Id = "v6-seat",
            Name = "V6App",
            LocalPort = proxyPort,
            BoundNodeId = directNode.Id,
            Enabled = true,
            KillSwitchEnabled = true,
            AllowSameGroupFailover = false
        };

        // 1. IPv6 开关关闭时：HTTP CONNECT [::1] 与 SOCKS5 IPv6 均必须被立即拦截
        server.UpdateTopology([seat], [directNode], new IsolationSettings { EnableIpv6 = false, GlobalKillSwitch = true });

        using (var c1 = new TcpClient())
        {
            await c1.ConnectAsync(IPAddress.Loopback, proxyPort);
            using var s = c1.GetStream();
            byte[] req = Encoding.ASCII.GetBytes("CONNECT [::1]:443 HTTP/1.1\r\nHost: [::1]:443\r\n\r\n");
            await s.WriteAsync(req);
            var buf = new byte[256];
            int rn = await s.ReadAsync(buf);
            string resp = Encoding.ASCII.GetString(buf, 0, rn);
            Assert.Contains("502", resp);
        }

        using (var c2 = new TcpClient())
        {
            await c2.ConnectAsync(IPAddress.Loopback, proxyPort);
            using var s = c2.GetStream();
            await s.WriteAsync(new byte[] { 0x05, 0x01, 0x00 });
            var mResp = new byte[2];
            await UpstreamConnector.ReadExactAsync(s, mResp, CancellationToken.None);

            // SOCKS5 CONNECT ::1:443 (ATYP = 0x04)
            byte[] v6Req = new byte[4 + 16 + 2];
            v6Req[0] = 0x05;
            v6Req[1] = 0x01;
            v6Req[2] = 0x00;
            v6Req[3] = 0x04;
            IPAddress.IPv6Loopback.GetAddressBytes().CopyTo(v6Req, 4);
            BinaryPrimitives.WriteUInt16BigEndian(v6Req.AsSpan(20, 2), 443);
            await s.WriteAsync(v6Req);

            var s5Resp = new byte[10];
            await UpstreamConnector.ReadExactAsync(s, s5Resp, CancellationToken.None);
            Assert.Equal(0x08, s5Resp[1]);
        }

        var blockedSnap = server.GetTrafficSnapshots().First(x => x.SeatId == "v6-seat");
        Assert.True(blockedSnap.Ipv6BlockedCount >= 2);

        // 2. IPv6 开关开启后：在支持 IPv6 的宿主环境下应可通过代理连向 [::1] 回显服务
        if (Socket.OSSupportsIPv6)
        {
            using var echoV6 = new TcpListener(IPAddress.IPv6Loopback, 0);
            echoV6.Start();
            int echoV6Port = ((IPEndPoint)echoV6.LocalEndpoint).Port;
            _ = Task.Run(async () =>
            {
                while (true)
                {
                    TcpClient c;
                    try { c = await echoV6.AcceptTcpClientAsync(); }
                    catch { break; }
                    _ = Task.Run(async () =>
                    {
                        using (c)
                        using (var s = c.GetStream())
                        {
                            var buf = new byte[128];
                            int n = await s.ReadAsync(buf);
                            if (n > 0) await s.WriteAsync(buf.AsMemory(0, n));
                        }
                    });
                }
            });

            server.UpdateTopology([seat], [directNode], new IsolationSettings { EnableIpv6 = true, GlobalKillSwitch = true });

            using var c3 = new TcpClient();
            await c3.ConnectAsync(IPAddress.Loopback, proxyPort);
            using var s3 = c3.GetStream();
            byte[] connectReq = Encoding.ASCII.GetBytes($"CONNECT [::1]:{echoV6Port} HTTP/1.1\r\nHost: [::1]:{echoV6Port}\r\n\r\n");
            await s3.WriteAsync(connectReq);

            var respBuf = new byte[256];
            int rn = await s3.ReadAsync(respBuf);
            Assert.Contains("200 Connection Established", Encoding.ASCII.GetString(respBuf, 0, rn));

            byte[] msg = Encoding.UTF8.GetBytes("hello-ipv6-hub");
            await s3.WriteAsync(msg);
            var echoBuf = new byte[64];
            int en = await s3.ReadAsync(echoBuf);
            Assert.Equal("hello-ipv6-hub", Encoding.UTF8.GetString(echoBuf, 0, en));
        }
    }

    [Fact]
    public void AppProxyTakeoverService_ShouldTakeoverAndRestoreConfigsWithoutDataLoss()
    {
        string sandbox = Path.Combine(Path.GetTempPath(), "aph-takeover-" + Guid.NewGuid().ToString("N")[..8]);
        string fakeHome = Path.Combine(sandbox, "home");
        string fakeRoaming = Path.Combine(sandbox, "roaming");
        string fakeLocal = Path.Combine(sandbox, "local");
        Directory.CreateDirectory(Path.Combine(fakeHome, ".claude"));
        Directory.CreateDirectory(Path.Combine(fakeRoaming, "Cursor", "User"));
        Directory.CreateDirectory(Path.Combine(fakeLocal, "Antigravity-Zh-Auto"));

        try
        {
            string claudeJson = Path.Combine(fakeHome, ".claude", "settings.json");
            File.WriteAllText(claudeJson, """
                {
                  "language": "zh-CN",
                  "env": {
                    "ANTHROPIC_AUTH_TOKEN": "sk-preserve-me",
                    "ANTHROPIC_BASE_URL": "https://api.example.com"
                  }
                }
                """);

            string cursorJson = Path.Combine(fakeRoaming, "Cursor", "User", "settings.json");
            File.WriteAllText(cursorJson, """
                {
                  // 用户已有注释和字体配置
                  "editor.fontSize": 14,
                  "http.proxy": "",
                }
                """);

            string agyScript = Path.Combine(fakeLocal, "Antigravity-Zh-Auto", "run-launch.ps1");
            const string originalScript = "$ErrorActionPreference = 'Continue'\r\n& node.exe cli.js launch\r\n";
            File.WriteAllText(agyScript, originalScript, new UTF8Encoding(true));

            var claudeSeat = new AppSeat { Id = "claude", Name = "Claude", LocalPort = 17891, Enabled = true };
            var cursorSeat = new AppSeat { Id = "cursor", Name = "Cursor", LocalPort = 17894, Enabled = true };
            var agySeat = new AppSeat { Id = "agy", Name = "Antigravity", LocalPort = 17893, Enabled = true };
            var gptSeat = new AppSeat { Id = "chatgpt", Name = "ChatGPT", LocalPort = 17892, Enabled = true };

            var svc = new AppProxyTakeoverService(
                fakeHome,
                fakeRoaming,
                fakeLocal,
                names => names.Contains("Antigravity", StringComparer.OrdinalIgnoreCase),
                forceMacOs: false);

            var before = svc.InspectAll([claudeSeat, gptSeat, agySeat, cursorSeat]);
            Assert.False(before.First(s => s.SeatId == "claude").IsTakenOver);
            Assert.False(before.First(s => s.SeatId == "cursor").IsTakenOver);
            Assert.False(before.First(s => s.SeatId == "agy").IsTakenOver);
            Assert.True(before.First(s => s.SeatId == "agy").IsProcessRunning);

            // 1. 启用接管并校验写入准确性与原有字段完好
            Assert.True(svc.SetTakeover(claudeSeat, true).Ok);
            Assert.True(svc.SetTakeover(cursorSeat, true).Ok);
            Assert.True(svc.SetTakeover(agySeat, true).Ok);

            var afterEnable = svc.InspectAll([claudeSeat, gptSeat, agySeat, cursorSeat]);
            Assert.True(afterEnable.First(s => s.SeatId == "claude").IsTakenOver);
            Assert.True(afterEnable.First(s => s.SeatId == "cursor").IsTakenOver);
            Assert.True(afterEnable.First(s => s.SeatId == "agy").IsTakenOver);

            var claudeNode = JsonNode.Parse(File.ReadAllText(claudeJson))!.AsObject();
            Assert.Equal("zh-CN", claudeNode["language"]!.GetValue<string>());
            Assert.Equal("sk-preserve-me", claudeNode["env"]!["ANTHROPIC_AUTH_TOKEN"]!.GetValue<string>());
            Assert.Equal("http://127.0.0.1:17891", claudeNode["env"]!["HTTPS_PROXY"]!.GetValue<string>());

            var jsoncOpts = new System.Text.Json.JsonDocumentOptions
            {
                CommentHandling = System.Text.Json.JsonCommentHandling.Skip,
                AllowTrailingCommas = true
            };
            string cursorEnabledRaw = File.ReadAllText(cursorJson);
            Assert.Contains("// 用户已有注释和字体配置", cursorEnabledRaw);
            var cursorNode = JsonNode.Parse(cursorEnabledRaw, null, jsoncOpts)!.AsObject();
            Assert.Equal(14, cursorNode["editor.fontSize"]!.GetValue<int>());
            Assert.Equal("http://127.0.0.1:17894", cursorNode["http.proxy"]!.GetValue<string>());

            string updatedScript = File.ReadAllText(agyScript);
            Assert.Contains("http://127.0.0.1:17893", updatedScript);
            Assert.Contains("& node.exe cli.js launch", updatedScript);

            // 2. 还原接管并校验原值 100% 恢复
            Assert.True(svc.SetTakeover(claudeSeat, false).Ok);
            Assert.True(svc.SetTakeover(cursorSeat, false).Ok);
            Assert.True(svc.SetTakeover(agySeat, false).Ok);

            var afterRestore = svc.InspectAll([claudeSeat, gptSeat, agySeat, cursorSeat]);
            Assert.False(afterRestore.First(s => s.SeatId == "claude").IsTakenOver);
            Assert.False(afterRestore.First(s => s.SeatId == "cursor").IsTakenOver);
            Assert.False(afterRestore.First(s => s.SeatId == "agy").IsTakenOver);

            var restoredClaude = JsonNode.Parse(File.ReadAllText(claudeJson))!.AsObject();
            Assert.Equal("sk-preserve-me", restoredClaude["env"]!["ANTHROPIC_AUTH_TOKEN"]!.GetValue<string>());
            Assert.Null(restoredClaude["env"]!["HTTPS_PROXY"]);

            string cursorRestoredRaw = File.ReadAllText(cursorJson);
            Assert.Contains("// 用户已有注释和字体配置", cursorRestoredRaw);
            var restoredCursor = JsonNode.Parse(cursorRestoredRaw, null, jsoncOpts)!.AsObject();
            Assert.Equal(14, restoredCursor["editor.fontSize"]!.GetValue<int>());
            Assert.Equal("", restoredCursor["http.proxy"]!.GetValue<string>());
            Assert.Null(restoredCursor["http.proxySupport"]);

            string restoredScript = File.ReadAllText(agyScript);
            Assert.DoesNotContain("AgentProxyHub", restoredScript);
            Assert.Contains("& node.exe cli.js launch", restoredScript);
        }
        finally
        {
            Directory.Delete(sandbox, recursive: true);
        }
    }

    [Fact]
    public async Task VerifyViaLocalSeatAsync_ShouldSendRealBytesThroughMixedProxyServer()
    {
        using var mockTarget = new TcpListener(IPAddress.Loopback, 0);
        mockTarget.Start();
        int targetPort = ((IPEndPoint)mockTarget.LocalEndpoint).Port;
        _ = Task.Run(async () =>
        {
            while (true)
            {
                TcpClient c;
                try { c = await mockTarget.AcceptTcpClientAsync(); }
                catch { break; }
                _ = Task.Run(async () =>
                {
                    using (c)
                    using (var s = c.GetStream())
                    {
                        var buf = new byte[1024];
                        _ = await s.ReadAsync(buf);
                        const string body = "ip=198.51.100.42\nloc=US\n";
                        byte[] resp = Encoding.ASCII.GetBytes(
                            $"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {body.Length}\r\nConnection: close\r\n\r\n{body}");
                        await s.WriteAsync(resp);
                        await s.FlushAsync();
                    }
                });
            }
        });

        using var upstreamSocks = new TcpListener(IPAddress.Loopback, 0);
        upstreamSocks.Start();
        int socksPort = ((IPEndPoint)upstreamSocks.LocalEndpoint).Port;
        _ = Task.Run(async () =>
        {
            while (true)
            {
                TcpClient c;
                try { c = await upstreamSocks.AcceptTcpClientAsync(); }
                catch { break; }
                _ = Task.Run(() => HandleMockSocks5Async(c, "u2", "p2"));
            }
        });

        var nicMgr = new PhysicalNicManager();
        var dns = new CleanDnsResolver(nicMgr);
        var connector = new UpstreamConnector(nicMgr, dns);
        var checker = new NodeHealthChecker(connector);
        using var server = new MixedProxyServer(connector);

        var node = new ProxyNode
        {
            Id = "n-tunnel-test",
            Name = "Mock-SOCKS5-Tunnel",
            Protocol = ProxyProtocol.SOCKS5,
            Host = "127.0.0.1",
            Port = socksPort,
            Username = "u2",
            Password = "p2",
            Enabled = true
        };

        int seatPort = GetFreeTcpPort();
        var seat = new AppSeat
        {
            Id = "agy",
            Name = "Antigravity",
            LocalPort = seatPort,
            BoundNodeId = node.Id,
            Enabled = true,
            KillSwitchEnabled = true,
            AllowSameGroupFailover = false
        };

        server.UpdateTopology([seat], [node], new IsolationSettings { GlobalKillSwitch = true });

        var res = await checker.VerifyViaLocalSeatAsync(
            seat.Id,
            seatPort,
            node,
            new IsolationSettings { GlobalKillSwitch = true },
            [("Trace", $"http://127.0.0.1:{targetPort}/cdn-cgi/trace")]);

        Assert.True(res.Ok);
        Assert.Equal("198.51.100.42", res.ExitIp);
        Assert.Equal("online", node.Status);
        Assert.NotNull(node.LatencyMs);

        var snap = server.GetTrafficSnapshots().First(x => x.SeatId == "agy");
        Assert.True(snap.TotalConnections >= 1);
        Assert.True(snap.BytesTx > 0 && snap.BytesRx > 0);
    }

    [Fact]
    public async Task ThroughputSamplerAndIncrementalSync_ShouldComputeRatesAndPickUpNewLogs()
    {
        // 1. 验证实时吞吐速率采样与闲置归零
        using var echo = new TcpListener(IPAddress.Loopback, 0);
        echo.Start();
        int echoPort = ((IPEndPoint)echo.LocalEndpoint).Port;
        _ = Task.Run(async () =>
        {
            while (true)
            {
                TcpClient c;
                try { c = await echo.AcceptTcpClientAsync(); }
                catch { break; }
                _ = Task.Run(async () =>
                {
                    using (c)
                    using (var s = c.GetStream())
                    {
                        var buf = new byte[512];
                        int n = await s.ReadAsync(buf);
                        if (n > 0) await s.WriteAsync(buf.AsMemory(0, n));
                    }
                });
            }
        });

        using var upstreamSocks = new TcpListener(IPAddress.Loopback, 0);
        upstreamSocks.Start();
        int socksPort = ((IPEndPoint)upstreamSocks.LocalEndpoint).Port;
        _ = Task.Run(async () =>
        {
            while (true)
            {
                TcpClient c;
                try { c = await upstreamSocks.AcceptTcpClientAsync(); }
                catch { break; }
                _ = Task.Run(() => HandleMockSocks5Async(c, "u3", "p3"));
            }
        });

        var nicMgr = new PhysicalNicManager();
        var dns = new CleanDnsResolver(nicMgr);
        var connector = new UpstreamConnector(nicMgr, dns);
        using var server = new MixedProxyServer(connector);

        var node = new ProxyNode
        {
            Id = "n-rate",
            Name = "RateTestNode",
            Protocol = ProxyProtocol.SOCKS5,
            Host = "127.0.0.1",
            Port = socksPort,
            Username = "u3",
            Password = "p3",
            Enabled = true
        };

        int seatPort = GetFreeTcpPort();
        var seat = new AppSeat
        {
            Id = "rate-seat",
            Name = "RateApp",
            LocalPort = seatPort,
            BoundNodeId = node.Id,
            Enabled = true,
            KillSwitchEnabled = true,
            AllowSameGroupFailover = false
        };
        server.UpdateTopology([seat], [node], new IsolationSettings { GlobalKillSwitch = true });

        using (var client = new TcpClient())
        {
            await client.ConnectAsync(IPAddress.Loopback, seatPort);
            using var s = client.GetStream();
            byte[] connectReq = Encoding.ASCII.GetBytes($"CONNECT 127.0.0.1:{echoPort} HTTP/1.1\r\nHost: 127.0.0.1:{echoPort}\r\n\r\n");
            await s.WriteAsync(connectReq);
            var respBuf = new byte[128];
            int rn = await s.ReadAsync(respBuf);
            Assert.Contains("200 Connection Established", Encoding.ASCII.GetString(respBuf, 0, rn));

            byte[] payload = Encoding.UTF8.GetBytes("throughput-sample-payload-1234567890");
            await s.WriteAsync(payload);
            var back = new byte[128];
            int bn = await s.ReadAsync(back);
            Assert.Equal(payload.Length, bn);
        }

        await Task.Delay(80);
        server.SampleThroughputRates();
        var activeSnap = server.GetTrafficSnapshots().First(x => x.SeatId == "rate-seat");
        Assert.True(activeSnap.BytesTxPerSec > 0 && activeSnap.BytesRxPerSec > 0);

        await Task.Delay(80);
        server.SampleThroughputRates();
        var idleSnap = server.GetTrafficSnapshots().First(x => x.SeatId == "rate-seat");
        Assert.Equal(0, idleSnap.BytesTxPerSec);
        Assert.Equal(0, idleSnap.BytesRxPerSec);

        // 2. 验证 5s 轮询底层增量解析：无变化命中缓存快路径，追加新行即时纳入统计
        string tempRoot = Path.Combine(Path.GetTempPath(), "aph-inc-" + Guid.NewGuid().ToString("N")[..8]);
        string agyDir = Path.Combine(tempRoot, ".gemini", "antigravity", "brain", "conv-r", ".system_generated", "logs");
        Directory.CreateDirectory(agyDir);
        string logFile = Path.Combine(agyDir, "transcript.jsonl");
        try
        {
            File.WriteAllText(logFile, "{\"step_index\":1,\"type\":\"PLANNER_RESPONSE\",\"created_at\":\"2026-11-26T10:00:00Z\",\"model\":\"gemini-2.5-pro\",\"input_tokens\":1000,\"cache_read_tokens\":0,\"output_tokens\":200}\n");

            var scanner = new SessionLogScanner(tempRoot);
            var stats = new UsageStatsService(scanner, new ModelPricingCatalog());

            var first = stats.SyncNow();
            Assert.Equal(1, first.ParsedEntries);

            var (_, _, unchanged) = scanner.ScanIncrementalWithChangeFlag();
            Assert.False(unchanged);

            File.AppendAllText(logFile, "{\"step_index\":2,\"type\":\"PLANNER_RESPONSE\",\"created_at\":\"2026-11-26T10:00:05Z\",\"model\":\"gemini-2.5-pro\",\"input_tokens\":500,\"cache_read_tokens\":0,\"output_tokens\":100}\n");
            var second = stats.SyncNow();
            Assert.Equal(2, second.ParsedEntries);

            var dash = stats.QueryDashboard("all", "all", "all", 1, 20, server.GetTrafficSnapshots());
            Assert.Equal(2, dash.TotalRequests);
            Assert.Equal(1800, dash.TotalTokens);
        }
        finally
        {
            Directory.Delete(tempRoot, recursive: true);
        }
    }

    [Fact]
    public void ProxyNodeImporter_ShouldParseAllL1AndL2ProtocolUris()
    {
        string ssCred = Convert.ToBase64String(Encoding.UTF8.GetBytes("aes-256-gcm:my-ss-pass"));
        string raw = $"""
                     trojan://tr-pass-1@jp.example.com:443?sni=cdn.example.com&allowInsecure=1#JP-Trojan
                     ss://{ssCred}@us.example.com:8388#US-SS
                     vless://11111111-2222-3333-4444-555555555555@edge.example.com:443?security=reality&sni=www.microsoft.com&pbk=PUBKEY123&sid=0a1b&fp=chrome&flow=xtls-rprx-vision#Reality-Edge
                     hy2://hy2-secret@hk.example.com:8443?sni=hk.example.com&obfs=salamander&obfs-password=obfspw#HK-Hy2
                     tuic://aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee:tuicpass@sg.example.com:443?sni=sg.example.com&congestion_control=bbr&alpn=h3#SG-TUIC
                     wg://PRIVKEY123@de.example.com:51820?publickey=PEERPUB&address=10.0.0.2/32&mtu=1280#DE-WG
                     """;

        var parsed = ProxyNodeImporter.Parse(raw, ProxyProtocol.SOCKS5, "全协议测试池");
        Assert.Equal(6, parsed.TotalLines);
        Assert.Equal(6, parsed.ValidCount);
        Assert.Equal(0, parsed.ErrorCount);

        var tr = parsed.Items[0].Node!;
        Assert.Equal(ProxyProtocol.TROJAN, tr.Protocol);
        Assert.Equal("native", tr.EngineKind);
        Assert.Equal("cdn.example.com", tr.Sni);
        Assert.True(tr.AllowInsecure);

        var ss = parsed.Items[1].Node!;
        Assert.Equal(ProxyProtocol.SHADOWSOCKS, ss.Protocol);
        Assert.Equal("aes-256-gcm", ss.Method);
        Assert.Equal("my-ss-pass", ss.Password);
        Assert.Equal("native", ss.EngineKind);

        var vless = parsed.Items[2].Node!;
        Assert.Equal(ProxyProtocol.VLESS, vless.Protocol);
        Assert.True(vless.RequiresSidecarEngine);
        Assert.Equal("PUBKEY123", vless.Extra!["pbk"]);

        var hy2 = parsed.Items[3].Node!;
        Assert.Equal(ProxyProtocol.HYSTERIA2, hy2.Protocol);
        Assert.True(hy2.RequiresSidecarEngine);
        Assert.Equal("salamander", hy2.Extra!["obfs"]);

        var tuic = parsed.Items[4].Node!;
        Assert.Equal(ProxyProtocol.TUIC, tuic.Protocol);
        Assert.Equal("tuicpass", tuic.Password);

        var wg = parsed.Items[5].Node!;
        Assert.Equal(ProxyProtocol.WIREGUARD, wg.Protocol);
        Assert.Equal("PRIVKEY123", wg.Password);
    }

    [Fact]
    public async Task NativeCryptoProtocols_ShouldVerifySha224TrojanAndShadowsocksAeadRoundtrip()
    {
        // 1. 验证 FIPS 180-4 SHA-224 标准向量
        Assert.Equal("d14a028c2a3a2bc9476102bb288234c415a2b01f828ea62ac5b3e42f", NativeCryptoProtocols.ComputeSha224Hex(""));
        Assert.Equal("23097d223405d8228642a477bda255b32aadbce4bda0b3f7e36c9da7", NativeCryptoProtocols.ComputeSha224Hex("abc"));

        byte[] trojanHdr = NativeCryptoProtocols.BuildTrojanConnectHeader("abc", "api.anthropic.com", 443);
        Assert.StartsWith("23097d223405d8228642a477bda255b32aadbce4bda0b3f7e36c9da7\r\n", Encoding.ASCII.GetString(trojanHdr, 0, 58));

        // 2. 端到端验证 Shadowsocks AEAD (aes-256-gcm & chacha20-ietf-poly1305) 双工加密解密
        foreach (string method in new[] { "aes-256-gcm", "chacha20-ietf-poly1305" })
        {
            using var listener = new TcpListener(IPAddress.Loopback, 0);
            listener.Start();
            int port = ((IPEndPoint)listener.LocalEndpoint).Port;

            Task serverTask = Task.Run(async () =>
            {
                using var srvClient = await listener.AcceptTcpClientAsync();
                using var ssServer = new ShadowsocksAeadStream(srvClient.GetStream(), method, "ss-secret-key");
                var buf = new byte[128];
                int n = await ssServer.ReadAsync(buf);
                await ssServer.WriteAsync(buf.AsMemory(0, n));
                await ssServer.FlushAsync();
            });

            using var cli = new TcpClient();
            await cli.ConnectAsync(IPAddress.Loopback, port);
            using var ssClient = new ShadowsocksAeadStream(cli.GetStream(), method, "ss-secret-key");
            byte[] plain = Encoding.UTF8.GetBytes($"hello-ss-{method}-payload");
            await ssClient.WriteAsync(plain);
            await ssClient.FlushAsync();

            var back = new byte[128];
            int rn = await ssClient.ReadAsync(back);
            Assert.Equal(Encoding.UTF8.GetString(plain), Encoding.UTF8.GetString(back, 0, rn));
            await serverTask;
        }
    }

    [Fact]
    public async Task DoubleHopRelayChain_And_SingBoxBridgeConfig_ShouldWorkEndToEnd()
    {
        // 1. 构造：本地目标回显 -> 落地 SOCKS5 -> 前置中转 SOCKS5 -> MixedProxyServer
        using var echo = new TcpListener(IPAddress.Loopback, 0);
        echo.Start();
        int echoPort = ((IPEndPoint)echo.LocalEndpoint).Port;
        _ = Task.Run(async () =>
        {
            while (true)
            {
                TcpClient c;
                try { c = await echo.AcceptTcpClientAsync(); }
                catch { break; }
                _ = Task.Run(async () =>
                {
                    using (c)
                    using (var s = c.GetStream())
                    {
                        var buf = new byte[128];
                        int n = await s.ReadAsync(buf);
                        if (n > 0) await s.WriteAsync(buf.AsMemory(0, n));
                    }
                });
            }
        });

        using var landingSocks = new TcpListener(IPAddress.Loopback, 0);
        landingSocks.Start();
        int landingPort = ((IPEndPoint)landingSocks.LocalEndpoint).Port;
        _ = Task.Run(async () =>
        {
            while (true)
            {
                TcpClient c;
                try { c = await landingSocks.AcceptTcpClientAsync(); }
                catch { break; }
                _ = Task.Run(() => HandleMockSocks5Async(c, "landU", "landP"));
            }
        });

        using var relaySocks = new TcpListener(IPAddress.Loopback, 0);
        relaySocks.Start();
        int relayPort = ((IPEndPoint)relaySocks.LocalEndpoint).Port;
        _ = Task.Run(async () =>
        {
            while (true)
            {
                TcpClient c;
                try { c = await relaySocks.AcceptTcpClientAsync(); }
                catch { break; }
                _ = Task.Run(() => HandleMockSocks5Async(c, "relayU", "relayP"));
            }
        });

        var nicMgr = new PhysicalNicManager();
        var dns = new CleanDnsResolver(nicMgr);
        var connector = new UpstreamConnector(nicMgr, dns);
        using var server = new MixedProxyServer(connector);

        var relayNode = new ProxyNode { Id = "n-relay", Name = "Relay", Protocol = ProxyProtocol.SOCKS5, Host = "127.0.0.1", Port = relayPort, Username = "relayU", Password = "relayP", Enabled = true };
        var landNode = new ProxyNode { Id = "n-land", Name = "Landing", Protocol = ProxyProtocol.SOCKS5, Host = "127.0.0.1", Port = landingPort, Username = "landU", Password = "landP", Enabled = true };
        int seatPort = GetFreeTcpPort();
        var seat = new AppSeat
        {
            Id = "chain-seat",
            Name = "ChainApp",
            LocalPort = seatPort,
            BoundNodeId = landNode.Id,
            RelayNodeId = relayNode.Id,
            Enabled = true,
            KillSwitchEnabled = true,
            AllowSameGroupFailover = false
        };
        server.UpdateTopology([seat], [relayNode, landNode], new IsolationSettings { GlobalKillSwitch = true });

        using (var client = new TcpClient())
        {
            await client.ConnectAsync(IPAddress.Loopback, seatPort);
            using var s = client.GetStream();
            byte[] req = Encoding.ASCII.GetBytes($"CONNECT 127.0.0.1:{echoPort} HTTP/1.1\r\nHost: 127.0.0.1:{echoPort}\r\n\r\n");
            await s.WriteAsync(req);
            var respBuf = new byte[128];
            int rn = await s.ReadAsync(respBuf);
            Assert.Contains("200 Connection Established", Encoding.ASCII.GetString(respBuf, 0, rn));

            byte[] msg = Encoding.UTF8.GetBytes("double-hop-chain-ok");
            await s.WriteAsync(msg);
            var back = new byte[64];
            int bn = await s.ReadAsync(back);
            Assert.Equal("double-hop-chain-ok", Encoding.UTF8.GetString(back, 0, bn));
        }

        var snap = server.GetTrafficSnapshots().First(x => x.SeatId == "chain-seat");
        Assert.True(snap.BytesTx > 0 && snap.BytesRx > 0);

        // 2. 验证 sing-box 隔离桥接配置生成与物理网卡 bind_interface 绑定
        var parsedL2 = ProxyNodeImporter.Parse(
            "vless://11111111-2222-3333-4444-555555555555@edge.example.com:443?security=reality&sni=www.microsoft.com&pbk=PK1&sid=01&fp=chrome#R1\n" +
            "hy2://pw@hk.example.com:443?sni=hk.example.com#H1");
        var l2Nodes = parsedL2.Items.Select(x => x.Node!).ToList();

        var (json, portMap) = SingBoxSidecarManager.BuildBridgeConfigJson(l2Nodes, "以太网", new IsolationSettings { EnableIpv6 = false });
        Assert.Equal(2, portMap.Count);
        Assert.Contains("\"bind_interface\": \"\\u4EE5\\u592A\\u7F51\"", json);
        Assert.Contains("\"type\": \"vless\"", json);
        Assert.Contains("\"type\": \"hysteria2\"", json);
        Assert.Contains("\"public_key\": \"PK1\"", json);
    }

    private static async Task HandleMockSocks5Async(TcpClient client, string expectedUser, string expectedPass)
    {
        using (client)
        using (var s = client.GetStream())
        {
            var hdr = new byte[2];
            await UpstreamConnector.ReadExactAsync(s, hdr, CancellationToken.None);
            var methods = new byte[hdr[1]];
            await UpstreamConnector.ReadExactAsync(s, methods, CancellationToken.None);
            await s.WriteAsync(new byte[] { 0x05, 0x02 });

            var authHdr = new byte[2];
            await UpstreamConnector.ReadExactAsync(s, authHdr, CancellationToken.None);
            var u = new byte[authHdr[1]];
            await UpstreamConnector.ReadExactAsync(s, u, CancellationToken.None);
            var pLen = new byte[1];
            await UpstreamConnector.ReadExactAsync(s, pLen, CancellationToken.None);
            var p = new byte[pLen[0]];
            await UpstreamConnector.ReadExactAsync(s, p, CancellationToken.None);

            if (Encoding.UTF8.GetString(u) != expectedUser || Encoding.UTF8.GetString(p) != expectedPass)
            {
                await s.WriteAsync(new byte[] { 0x01, 0x01 });
                return;
            }
            await s.WriteAsync(new byte[] { 0x01, 0x00 });

            var req = new byte[4];
            await UpstreamConnector.ReadExactAsync(s, req, CancellationToken.None);
            if (req[3] != 0x01) return;
            var ipBytes = new byte[4];
            await UpstreamConnector.ReadExactAsync(s, ipBytes, CancellationToken.None);
            var portBytes = new byte[2];
            await UpstreamConnector.ReadExactAsync(s, portBytes, CancellationToken.None);
            int port = BinaryPrimitives.ReadUInt16BigEndian(portBytes);

            using var target = new TcpClient();
            await target.ConnectAsync(new IPAddress(ipBytes), port);
            await s.WriteAsync(new byte[] { 0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0 });
            using var ts = target.GetStream();
            await Task.WhenAny(s.CopyToAsync(ts), ts.CopyToAsync(s));
        }
    }

    private static int GetFreeTcpPort()
    {
        using var l = new TcpListener(IPAddress.Loopback, 0);
        l.Start();
        return ((IPEndPoint)l.LocalEndpoint).Port;
    }

    private static byte[] BuildMinimalTlsClientHello(string serverName)
    {
        byte[] nameBytes = Encoding.ASCII.GetBytes(serverName);
        using var ext = new MemoryStream();
        // server_name extension (0x0000)
        ext.Write(new byte[] { 0x00, 0x00 });
        ushort extLen = (ushort)(nameBytes.Length + 5);
        ext.Write(new byte[] { (byte)(extLen >> 8), (byte)(extLen & 0xFF) });
        ushort listLen = (ushort)(nameBytes.Length + 3);
        ext.Write(new byte[] { (byte)(listLen >> 8), (byte)(listLen & 0xFF) });
        ext.WriteByte(0x00); // host_name
        ext.Write(new byte[] { (byte)(nameBytes.Length >> 8), (byte)(nameBytes.Length & 0xFF) });
        ext.Write(nameBytes);
        byte[] extBytes = ext.ToArray();

        using var hello = new MemoryStream();
        hello.Write(new byte[] { 0x03, 0x03 }); // TLS 1.2
        hello.Write(new byte[32]);              // Random
        hello.WriteByte(0x00);                  // SessionID len
        hello.Write(new byte[] { 0x00, 0x02, 0x13, 0x01 }); // CipherSuites
        hello.Write(new byte[] { 0x01, 0x00 }); // Compression
        hello.Write(new byte[] { (byte)(extBytes.Length >> 8), (byte)(extBytes.Length & 0xFF) });
        hello.Write(extBytes);
        byte[] helloBody = hello.ToArray();

        using var handshake = new MemoryStream();
        handshake.WriteByte(0x01); // ClientHello
        handshake.WriteByte(0x00);
        handshake.WriteByte((byte)(helloBody.Length >> 8));
        handshake.WriteByte((byte)(helloBody.Length & 0xFF));
        handshake.Write(helloBody);
        byte[] hsBytes = handshake.ToArray();

        using var record = new MemoryStream();
        record.WriteByte(0x16); // Handshake
        record.Write(new byte[] { 0x03, 0x01 });
        record.Write(new byte[] { (byte)(hsBytes.Length >> 8), (byte)(hsBytes.Length & 0xFF) });
        record.Write(hsBytes);
        return record.ToArray();
    }

    [Fact]
    public void ProxyNodeImporter_ShouldParseClashYamlInlineAndBlockSubscriptions()
    {
        const string clashYaml = """
            port: 7890
            proxies:
              - { name: "HK-Trojan-Inline", type: trojan, server: hk.example.com, port: 443, password: "pw1", sni: "cdn.example.com", skip-cert-verify: true }
              - { name: "JP-SS-Inline", type: ss, server: jp.example.com, port: 8388, cipher: aes-256-gcm, password: "pw2" }
              - name: "US-VLESS-Reality"
                type: vless
                server: us.example.com
                port: 443
                uuid: 11111111-2222-3333-4444-555555555555
                tls: true
                servername: www.apple.com
                flow: xtls-rprx-vision
                client-fingerprint: chrome
                reality-opts:
                  public-key: test-pbk-123
                  short-id: abcd
              - name: "SG-Hy2-Block"
                type: hysteria2
                server: sg.example.com
                port: 443
                password: hy2-secret
                sni: sg.example.com
                obfs: salamander
                obfs-password: obfs-pw
            proxy-groups:
              - name: Proxy
                type: select
            """;

        var res = ProxyNodeImporter.Parse(clashYaml, ProxyProtocol.SOCKS5, "机场订阅测试");
        Assert.Equal(4, res.ValidCount);
        Assert.Equal(0, res.ErrorCount);

        var nodes = res.Items.Where(i => i.Valid).Select(i => i.Node!).ToList();
        var trojan = Assert.Single(nodes, n => n.Protocol == ProxyProtocol.TROJAN);
        Assert.Equal("cdn.example.com", trojan.Sni);
        Assert.True(trojan.AllowInsecure);

        var ss = Assert.Single(nodes, n => n.Protocol == ProxyProtocol.SHADOWSOCKS);
        Assert.Equal("aes-256-gcm", ss.Method);

        var vless = Assert.Single(nodes, n => n.Protocol == ProxyProtocol.VLESS);
        Assert.Equal("test-pbk-123", vless.Extra?["pbk"]);
        Assert.Equal("abcd", vless.Extra?["sid"]);
        Assert.Equal("xtls-rprx-vision", vless.Extra?["flow"]);

        var hy2 = Assert.Single(nodes, n => n.Protocol == ProxyProtocol.HYSTERIA2);
        Assert.Equal("salamander", hy2.Extra?["obfs"]);
        Assert.Equal("obfs-pw", hy2.Extra?["obfs-password"]);
    }

    [Fact]
    public void SessionLogScanner_AntigravityShouldComputeForwardDurationAndEstimatedTtft()
    {
        string tmp = Path.Combine(Path.GetTempPath(), $"aph_agy_ttft_{Guid.NewGuid():N}.jsonl");
        try
        {
            File.WriteAllLines(tmp, [
                """{"step_index":1,"type":"GENERIC","created_at":"2026-11-26T17:05:54Z"}""",
                """{"step_index":2,"type":"PLANNER_RESPONSE","created_at":"2026-11-26T17:05:57Z","model":"gemini-4-neon-medium","input_tokens":3505,"cache_read_tokens":273763,"output_tokens":2800,"thinking":"analyzing request carefully"}""",
                """{"step_index":3,"type":"GENERIC","created_at":"2026-11-26T17:06:29Z"}"""
            ]);

            var entries = SessionLogScanner.ParseAntigravityTranscript(tmp);
            var e = Assert.Single(entries);
            Assert.Equal(32.0, e.DurationSeconds);
            Assert.Equal(87.5, e.TokensPerSecond);
            Assert.NotNull(e.FirstTokenSeconds);
            Assert.InRange(e.FirstTokenSeconds!.Value, 0.5, 31.9);
        }
        finally
        {
            if (File.Exists(tmp)) File.Delete(tmp);
        }
    }

    [Fact]
    public void HubStateStore_ShouldMergeAll15SupportedAppsWithoutOverwritingExistingSeats()
    {
        string tmpDir = Path.Combine(Path.GetTempPath(), $"aph_apps15_{Guid.NewGuid():N}");
        Directory.CreateDirectory(tmpDir);
        try
        {
            var store = new AgentProxyHub.Core.Storage.HubStateStore(tmpDir);
            var doc = store.LoadOrCreateDefault();
            Assert.Equal(22, doc.Seats.Count);
            string[] expectedIds =
            [
                "claude", "chatgpt", "agy", "cursor", "claude-desktop", "chatgpt-desktop",
                "gemini-cli", "grok-build", "opencode", "openclaw", "hermes",
                "pi", "minimax-code", "kimi-code", "deepseek-harness", "oh-my-pi"
            ];
            foreach (string id in expectedIds)
            {
                Assert.Contains(doc.Seats, s => s.Id == id);
            }

            // 验证通用无损启动器接管与还原（以 gemini-cli 为例）
            var svc = new AppProxyTakeoverService(tmpDir, tmpDir, tmpDir, _ => false, forceMacOs: false);
            var gemini = doc.Seats.First(s => s.Id == "gemini-cli");
            var (okOn, _, stOn) = svc.SetTakeover(gemini, true);
            Assert.True(okOn);
            Assert.True(stOn.IsTakenOver);
            var (okOff, _, stOff) = svc.SetTakeover(gemini, false);
            Assert.True(okOff);
            Assert.False(stOff.IsTakenOver);
        }
        finally
        {
            if (Directory.Exists(tmpDir)) Directory.Delete(tmpDir, true);
        }
    }

    [Fact]
    public async Task MixedProxyServer_ShouldHotReloadPortWhenSameAppSeatReferenceMutated()
    {
        var nic = new PhysicalNicManager();
        var dns = new CleanDnsResolver(nic);
        var connector = new UpstreamConnector(nic, dns);
        using var server = new MixedProxyServer(connector);

        int p1 = GetFreeTcpPort();
        int p2 = GetFreeTcpPort();
        var seat = new AppSeat { Id = "claude", Name = "Claude", LocalPort = p1, BoundNodeId = "direct-phy", Enabled = true };
        var direct = new ProxyNode { Id = "direct-phy", Protocol = ProxyProtocol.DIRECT_PHYSICAL, Host = "physical-nic", Enabled = true };
        var iso = new IsolationSettings { EnableIpv6 = false };

        server.UpdateTopology([seat], [direct], iso);
        Assert.Equal(p1, server.GetBoundPort("claude"));

        // 模拟 HubHostFactory 原位修改同一个 AppSeat 引用对象的 LocalPort
        seat.LocalPort = p2;
        server.UpdateTopology([seat], [direct], iso);
        Assert.Equal(p2, server.GetBoundPort("claude"));

        using var probe = new TcpClient();
        await probe.ConnectAsync(IPAddress.Loopback, p2);
        Assert.True(probe.Connected);
    }

    [Fact]
    public void SingBoxSidecarManager_BuildBridgeConfigShouldPreserveExistingPortsOnUnion()
    {
        var n1 = new ProxyNode { Id = "n_active", Protocol = ProxyProtocol.VLESS, Host = "a.example.com", Port = 443, Username = "u1" };
        var n2 = new ProxyNode { Id = "n_verify", Protocol = ProxyProtocol.HYSTERIA2, Host = "b.example.com", Port = 443, Password = "p2" };
        var iso = new IsolationSettings();

        var (_, map1) = SingBoxSidecarManager.BuildBridgeConfigJson([n1], "Ethernet", iso, basePort: 18500);
        int originalPort = map1["n_active"];

        // 当新临时验真节点排在前面并入时，已有活跃节点端口必须保持原值不发生漂移
        var (_, map2) = SingBoxSidecarManager.BuildBridgeConfigJson([n2, n1], "Ethernet", iso, basePort: 18500, previousPorts: map1);
        Assert.Equal(originalPort, map2["n_active"]);
        Assert.NotEqual(originalPort, map2["n_verify"]);
    }

    [Fact]
    public void LoopbackSecurityGuard_ShouldBlockDnsRebindingAndCrossOriginWrites()
    {
        Assert.True(LoopbackSecurityGuard.IsAllowedRequest("127.0.0.1:17880", "POST", "http://127.0.0.1:17880", isApiRoute: true));
        Assert.True(LoopbackSecurityGuard.IsAllowedRequest("localhost:17880", "PUT", "http://localhost:5173", isApiRoute: true));
        Assert.True(LoopbackSecurityGuard.IsAllowedRequest("[::1]:17880", "POST", null, isApiRoute: true));

        // 拦截 DNS Rebinding 恶意域名 Host
        Assert.False(LoopbackSecurityGuard.IsAllowedRequest("evil-rebind.attacker.com:17880", "GET", null, isApiRoute: true));
        // 拦截外部网页跨站 POST (CSRF)
        Assert.False(LoopbackSecurityGuard.IsAllowedRequest("127.0.0.1:17880", "POST", "https://malicious.site", isApiRoute: true));
        // 拦截沙箱 iframe Origin: null 写请求
        Assert.False(LoopbackSecurityGuard.IsAllowedRequest("127.0.0.1:17880", "DELETE", "null", isApiRoute: true));
    }

    [Fact]
    public void CredentialVault_EncryptsAtRest_AndMigratesLegacyPlaintextState()
    {
        string tmpDir = Path.Combine(Path.GetTempPath(), $"aph_vault_{Guid.NewGuid():N}");
        Directory.CreateDirectory(tmpDir);
        try
        {
            string statePath = Path.Combine(tmpDir, "state.json");
            // 写入一个模拟 v0.4.4 明文密码与订阅 Token 的旧版配置文件
            File.WriteAllText(statePath, """
            {
              "nodes": [
                {
                  "id": "n-legacy",
                  "name": "Legacy-SS",
                  "protocol": "SHADOWSOCKS",
                  "host": "1.2.3.4",
                  "port": 8388,
                  "password": "super-secret-legacy-pw",
                  "method": "aes-256-gcm"
                }
              ],
              "subscriptions": [
                {
                  "id": "sub-1",
                  "name": "LegacySub",
                  "url": "https://sub.example.com/api/v1/client/subscribe?token=secret999"
                }
              ],
              "seats": []
            }
            """);

            var store = new AgentProxyHub.Core.Storage.HubStateStore(tmpDir);
            var doc = store.LoadOrCreateDefault();

            // 1. 内存中必须已透明解密并可供转发内核零开销读取
            Assert.Equal("super-secret-legacy-pw", doc.Nodes[0].Password);
            Assert.Equal("https://sub.example.com/api/v1/client/subscribe?token=secret999", doc.Subscriptions[0].Url);

            // 2. 磁盘上应已自动完成迁移加密，绝不包含明文密码与订阅 Token
            string rawOnDisk = File.ReadAllText(statePath);
            Assert.DoesNotContain("super-secret-legacy-pw", rawOnDisk, StringComparison.Ordinal);
            Assert.DoesNotContain("secret999", rawOnDisk, StringComparison.Ordinal);
            Assert.Contains("enc:v1:", rawOnDisk, StringComparison.Ordinal);

            // 3. 脱敏副本不得向前端/导出接口返回密码
            var redacted = doc.Nodes[0].ToRedactedCopy();
            Assert.Null(redacted.Password);
            Assert.True(redacted.HasCredential);
        }
        finally
        {
            if (Directory.Exists(tmpDir)) Directory.Delete(tmpDir, true);
        }
    }

    [Fact]
    public void Importer_SupportsHostPortAtUserPass_ProfileTitle_AndFlagsInsecureUnapproved()
    {
        string raw = "38.154.227.14:1080@alice:pass123#US-Home\ntrojan://pw@jp.example.com:443?allowInsecure=1#JP-Insecure";
        var parsed = ProxyNodeImporter.Parse(raw, ProxyProtocol.SOCKS5, "测试组");
        Assert.Equal(2, parsed.ValidCount);

        var homeNode = parsed.Items[0].Node!;
        Assert.Equal("38.154.227.14", homeNode.Host);
        Assert.Equal(1080, homeNode.Port);
        Assert.Equal("alice", homeNode.Username);
        Assert.Equal("pass123", homeNode.Password);
        Assert.True(homeNode.InsecureApproved);

        var insecureNode = parsed.Items[1].Node!;
        Assert.True(insecureNode.AllowInsecure);
        Assert.False(insecureNode.InsecureApproved);

        string titleB64 = Convert.ToBase64String(Encoding.UTF8.GetBytes("高速住宅专线池"));
        var headers = new Dictionary<string, IEnumerable<string>>(StringComparer.OrdinalIgnoreCase)
        {
            ["profile-title"] = [$"base64:{titleB64}"]
        };
        string title = ProxyNodeImporter.ExtractSubscriptionName(headers, new Uri("https://sub.example.com/sub?token=abc"));
        Assert.Equal("高速住宅专线池", title);
    }

    [Fact]
    public void SubscriptionSync_SnapshotDrift_PreservesBoundSeatNode()
    {
        var oldBoundNode = new ProxyNode
        {
            Id = "n-bound",
            Name = "US-01",
            Group = "机场池",
            Protocol = ProxyProtocol.SOCKS5,
            Host = "38.154.227.14",
            Port = 1080,
            Username = "u1",
            Password = "p1",
            SourceSubscriptionId = "sub_1"
        };
        var doc = new HubStateDocument
        {
            Nodes = [oldBoundNode],
            Seats =
            [
                new AppSeat { Id = "claude", Name = "Claude", LocalPort = 17891, BoundNodeId = "n-bound", Enabled = true }
            ],
            Subscriptions =
            [
                new SubscriptionSource { Id = "sub_1", Name = "机场池", Group = "机场池", Url = "https://sub.example.com/s" }
            ]
        };

        // 模拟订阅刷新：原节点密码改变，触发快照防漂移保护
        var changedIncoming = new ProxyNode
        {
            Id = "n-new",
            Name = "US-01",
            Group = "机场池",
            Protocol = ProxyProtocol.SOCKS5,
            Host = "38.154.227.14",
            Port = 1080,
            Username = "u1",
            Password = "p2-changed"
        };

        var diff = SubscriptionSyncEngine.MergeParsedNodes(doc, doc.Subscriptions[0], [changedIncoming]);
        Assert.Equal(1, diff.DriftCount);
        Assert.True(doc.Seats[0].HasNodeDrift);
        Assert.Equal("p1", oldBoundNode.Password);
        Assert.Contains("[快照锁定]", oldBoundNode.Name);
        Assert.Null(oldBoundNode.SourceSubscriptionId);
        Assert.Equal(2, doc.Nodes.Count);
    }

    [Fact]
    public void HubEventLogger_RedactsBearerTokensUrlsAndEncryptedBlobs()
    {
        string raw = "Fetch https://alice:secretPass99@sub.example.com/config?token=abc12345 failed with Authorization: Bearer sk-live-9876543210abcdef and blob enc:v1:AAAA1234/+==";
        string sanitized = AgentProxyHub.Core.Diagnostics.HubEventLogger.RedactSecrets(raw);

        Assert.DoesNotContain("secretPass99", sanitized, StringComparison.Ordinal);
        Assert.DoesNotContain("abc12345", sanitized, StringComparison.Ordinal);
        Assert.DoesNotContain("sk-live-9876543210abcdef", sanitized, StringComparison.Ordinal);
        Assert.DoesNotContain("AAAA1234", sanitized, StringComparison.Ordinal);
        Assert.Contains("://***:***@", sanitized, StringComparison.Ordinal);
        Assert.Contains("Bearer [REDACTED]", sanitized, StringComparison.Ordinal);
    }

    [Fact]
    public void SessionScanner_MergesAntigravityCliWithoutDoubleCounting_AndCalculatesCacheSavingsAndHeatmap()
    {
        string tempRoot = Path.Combine(Path.GetTempPath(), $"aph_cli_hm_{Guid.NewGuid():N}");
        string desktopDir = Path.Combine(tempRoot, ".gemini", "antigravity", "brain", "conv-shared", ".system_generated", "logs");
        string cliSharedDir = Path.Combine(tempRoot, ".gemini", "antigravity-cli", "brain", "conv-shared", ".system_generated", "logs");
        string cliOnlyDir = Path.Combine(tempRoot, ".gemini", "antigravity-cli", "brain", "conv-cli-only", ".system_generated", "logs");
        Directory.CreateDirectory(desktopDir);
        Directory.CreateDirectory(cliSharedDir);
        Directory.CreateDirectory(cliOnlyDir);

        try
        {
            string todayIso = DateTimeOffset.UtcNow.ToString("yyyy-MM-ddTHH:mm:ssZ");
            string lineShared = $"{{\"step_index\":2,\"type\":\"PLANNER_RESPONSE\",\"created_at\":\"{todayIso}\",\"model\":\"gemini-2.5-pro\",\"input_tokens\":100000,\"cache_read_tokens\":1000000,\"output_tokens\":2000}}";
            string lineCliOnly = $"{{\"step_index\":1,\"type\":\"PLANNER_RESPONSE\",\"created_at\":\"{todayIso}\",\"model\":\"gemini-2.5-pro\",\"input_tokens\":50000,\"cache_read_tokens\":0,\"output_tokens\":1000}}";

            File.WriteAllLines(Path.Combine(desktopDir, "transcript.jsonl"), [lineShared]);
            File.WriteAllLines(Path.Combine(cliSharedDir, "transcript.jsonl"), [lineShared]);
            File.WriteAllLines(Path.Combine(cliOnlyDir, "transcript.jsonl"), [lineCliOnly]);

            var scanner = new SessionLogScanner(tempRoot);
            var pricing = new ModelPricingCatalog();
            var stats = new UsageStatsService(scanner, pricing);

            var sync = stats.SyncNow();
            Assert.Equal(2, sync.ParsedEntries); // 共享会话不双计 + CLI 独占会话纳入

            var dash = stats.QueryDashboard("today", "all", "all", 1, 20, []);
            Assert.Equal(2, dash.TotalRequests);
            Assert.True(dash.TotalCacheSavedUsd > 0.9); // gemini-2.5-pro: (1.25 - 0.31) * 1M / 1M = 0.94
            Assert.Equal(365, dash.ActivityHeatmap.Count);
            Assert.True(dash.ActiveDaysLastYear >= 1);
            Assert.Contains(dash.ActivityHeatmap, c => c.Requests == 2 && c.Level > 0);
        }
        finally
        {
            if (Directory.Exists(tempRoot)) Directory.Delete(tempRoot, true);
        }
    }

    [Fact]
    public void DefaultSeats_Contains21BuiltInApps_And_TakeoverSupportsNewIdes()
    {
        string tempRoot = Path.Combine(Path.GetTempPath(), $"aph_21apps_{Guid.NewGuid():N}");
        string hubDir = Path.Combine(tempRoot, ".agent-proxy-hub");
        string roaming = Path.Combine(tempRoot, "AppData", "Roaming");
        string local = Path.Combine(tempRoot, "AppData", "Local");
        Directory.CreateDirectory(hubDir);
        Directory.CreateDirectory(roaming);
        Directory.CreateDirectory(local);

        try
        {
            var store = new HubStateStore(hubDir);
            var doc = store.LoadOrCreateDefault();
            Assert.Equal(22, doc.Seats.Count);

            string[] addedIds = ["chatgpt-desktop", "windsurf", "kiro", "vscode-copilot", "zed", "trae", "codebuddy"];
            foreach (string id in addedIds)
            {
                Assert.Contains(doc.Seats, s => s.Id == id);
            }

            // 预置 Windsurf 与 Zed 已有设置，验证无损接管保留原有配置并可精准还原
            string windsurfSettings = Path.Combine(roaming, "Windsurf", "User", "settings.json");
            Directory.CreateDirectory(Path.GetDirectoryName(windsurfSettings)!);
            File.WriteAllText(windsurfSettings, "{\n  \"editor.fontSize\": 15\n}");

            string zedSettings = Path.Combine(tempRoot, ".config", "zed", "settings.json");
            Directory.CreateDirectory(Path.GetDirectoryName(zedSettings)!);
            File.WriteAllText(zedSettings, "{\n  \"theme\": \"One Dark\"\n}");

            var takeover = new AppProxyTakeoverService(tempRoot, roaming, local, _ => false, forceMacOs: false);

            var wsSeat = doc.Seats.First(s => s.Id == "windsurf");
            var (wsOk, _, wsStatus) = takeover.SetTakeover(wsSeat, true);
            Assert.True(wsOk);
            Assert.True(wsStatus.IsTakenOver);
            string wsWritten = File.ReadAllText(windsurfSettings);
            Assert.Contains($"http://127.0.0.1:{wsSeat.LocalPort}", wsWritten);
            Assert.Contains("15", wsWritten);

            var (wsRestoreOk, _, wsRestoredStatus) = takeover.SetTakeover(wsSeat, false);
            Assert.True(wsRestoreOk);
            Assert.False(wsRestoredStatus.IsTakenOver);
            string wsRestored = File.ReadAllText(windsurfSettings);
            Assert.DoesNotContain("http.proxy", wsRestored);
            Assert.Contains("15", wsRestored);

            var zedSeat = doc.Seats.First(s => s.Id == "zed");
            var (zedOk, _, zedStatus) = takeover.SetTakeover(zedSeat, true);
            Assert.True(zedOk);
            Assert.True(zedStatus.IsTakenOver);
            string zedWritten = File.ReadAllText(zedSettings);
            Assert.Contains($"http://127.0.0.1:{zedSeat.LocalPort}", zedWritten);
            Assert.Contains("One Dark", zedWritten);

            var (zedRestoreOk, _, _) = takeover.SetTakeover(zedSeat, false);
            Assert.True(zedRestoreOk);
            Assert.DoesNotContain($"127.0.0.1:{zedSeat.LocalPort}", File.ReadAllText(zedSettings));
        }
        finally
        {
            if (Directory.Exists(tempRoot)) Directory.Delete(tempRoot, true);
        }
    }

    [Fact]
    public async Task AppInstanceManager_AllocatesUniquePorts_And_AntigravityRestartIsHardBlocked()
    {
        string tempRoot = Path.Combine(Path.GetTempPath(), $"aph_inst_{Guid.NewGuid():N}");
        string hubDir = Path.Combine(tempRoot, ".agent-proxy-hub");
        Directory.CreateDirectory(hubDir);

        try
        {
            var store = new HubStateStore(hubDir);
            var doc = store.LoadOrCreateDefault();
            var takeover = new AppProxyTakeoverService(tempRoot, tempRoot, tempRoot, _ => false, forceMacOs: false);
            var mgr = new AppInstanceManager(store, takeover);

            string p1Dir = Path.Combine(tempRoot, "profiles", "c1");
            string p2Dir = Path.Combine(tempRoot, "profiles", "c2");
            var inst1 = mgr.CreateInstance(doc, "cursor", "工作账号", p1Dir, "direct-phy");
            var inst2 = mgr.CreateInstance(doc, "cursor", "个人账号", p2Dir, "direct-phy");

            Assert.NotEqual(inst1.LocalPort, inst2.LocalPort);
            Assert.True(Directory.Exists(p1Dir));
            Assert.True(Directory.Exists(p2Dir));

            var baseCursor = doc.Seats.First(s => s.Id == "cursor");
            var vSeat = inst1.ToVirtualSeat(baseCursor);
            Assert.Equal($"cursor:inst:{inst1.Id}", vSeat.Id);
            Assert.True(vSeat.IsInstance);
            Assert.Equal(inst1.LocalPort, vSeat.LocalPort);

            // 验证 Antigravity 席位严禁强制重启（防误杀当前宿主 IDE 会话）
            var agySeat = doc.Seats.First(s => s.Id == "agy");
            var (restartOk, restartMsg) = await takeover.GracefulRestartWithProxyAsync(agySeat);
            Assert.False(restartOk);
            Assert.Contains("Antigravity", restartMsg);
        }
        finally
        {
            if (Directory.Exists(tempRoot)) Directory.Delete(tempRoot, true);
        }
    }

    [Fact]
    public async Task SingBoxSidecarManager_ImportOfflinePackage_VerifiesSha256_And_BlocksZipSlip()
    {
        string tempRoot = Path.Combine(Path.GetTempPath(), $"aph_sb_imp_{Guid.NewGuid():N}");
        Directory.CreateDirectory(tempRoot);

        try
        {
            using var sidecar = new SingBoxSidecarManager(tempRoot);

            // 1. 构造含 Zip-Slip 恶意目录穿越条目的压缩包并验证拦截
            string evilZip = Path.Combine(tempRoot, "evil.zip");
            using (var zip = System.IO.Compression.ZipFile.Open(evilZip, System.IO.Compression.ZipArchiveMode.Create))
            {
                var entry = zip.CreateEntry("../../evil.exe");
                using var sw = new StreamWriter(entry.Open());
                sw.Write("evil");
            }
            var (evilOk, evilMsg, _) = await sidecar.ImportOfflinePackageAsync(evilZip);
            Assert.False(evilOk);
            Assert.Contains("Zip-Slip", evilMsg);

            // 2. 构造合法 sing-box 压缩包并检验 SHA-256 严格比对
            string binName = OperatingSystem.IsWindows() ? "sing-box.exe" : "sing-box";
            string goodZip = Path.Combine(tempRoot, "good-singbox.zip");
            using (var zip = System.IO.Compression.ZipFile.Open(goodZip, System.IO.Compression.ZipArchiveMode.Create))
            {
                var entry = zip.CreateEntry($"sing-box-1.11.0/{binName}");
                using var sw = new StreamWriter(entry.Open());
                sw.Write("MZ-fake-sing-box-payload-for-sha256-test");
            }

            string wrongSha = new('0', 64);
            var (badShaOk, badShaMsg, _) = await sidecar.ImportOfflinePackageAsync(goodZip, wrongSha);
            Assert.False(badShaOk);
            Assert.Contains("SHA-256", badShaMsg);

            string actualZipSha = SingBoxSidecarManager.ComputeFileSha256Safe(goodZip)!;
            var (goodOk, _, goodStatus) = await sidecar.ImportOfflinePackageAsync(goodZip, actualZipSha);
            Assert.True(goodOk);
            Assert.True(goodStatus.Installed);
            Assert.False(string.IsNullOrWhiteSpace(goodStatus.BinarySha256));
        }
        finally
        {
            if (Directory.Exists(tempRoot)) Directory.Delete(tempRoot, true);
        }
    }

    [Fact]
    public void WebDavSyncService_EncryptAndDecryptDocument_RoundTripsCrossMachine_And_RejectsWrongPassphrase()
    {
        var doc = new HubStateDocument
        {
            Nodes =
            [
                new ProxyNode
                {
                    Id = "n-dav-1",
                    Name = "Tokyo-Static",
                    Protocol = ProxyProtocol.SOCKS5,
                    Host = "203.0.113.88",
                    Port = 1080,
                    Username = "alice",
                    Password = "node-s3cr3t-password"
                }
            ],
            Instances =
            [
                new ManagedAppInstance
                {
                    Id = "inst-work1",
                    BaseSeatId = "cursor",
                    Name = "工作账号",
                    ProfileDir = @"C:\Profiles\Work",
                    LocalPort = 17920,
                    BoundNodeId = "n-dav-1"
                }
            ],
            Preferences = new HubUiPreferences
            {
                CloseAction = "minimize_to_tray",
                WebDavUrl = "https://dav.example.com/dav/",
                WebDavPassword = "master-webdav-password",
                WebDavSyncPassphrase = "sync-passphrase-2026"
            }
        };

        string encrypted = WebDavSyncService.EncryptDocument(doc, "sync-passphrase-2026");
        Assert.DoesNotContain("node-s3cr3t-password", encrypted, StringComparison.Ordinal);
        Assert.DoesNotContain("master-webdav-password", encrypted, StringComparison.Ordinal);

        Assert.Throws<InvalidDataException>(() =>
            WebDavSyncService.DecryptDocument(encrypted, "wrong-passphrase"));

        var restored = WebDavSyncService.DecryptDocument(encrypted, "sync-passphrase-2026");
        Assert.Single(restored.Nodes);
        Assert.Equal("node-s3cr3t-password", restored.Nodes[0].Password);
        Assert.Single(restored.Instances);
        Assert.Equal("工作账号", restored.Instances[0].Name);
        Assert.Null(restored.Preferences.WebDavPassword);
    }

    [Fact]
    public void SessionScanner_ExtractsWorkspaceAndBuildsConversationAudit_ForClaudeAndCodex()
    {
        string tempRoot = Path.Combine(Path.GetTempPath(), $"aph_audit_{Guid.NewGuid():N}");
        string claudeProj = Path.Combine(tempRoot, ".claude", "projects", "proj-demo");
        Directory.CreateDirectory(claudeProj);

        try
        {
            string t1 = DateTimeOffset.UtcNow.AddMinutes(-2).ToString("yyyy-MM-ddTHH:mm:ssZ");
            string t2 = DateTimeOffset.UtcNow.AddMinutes(-1).ToString("yyyy-MM-ddTHH:mm:ssZ");
            string sessionFile = Path.Combine(claudeProj, "conv-audit-99.jsonl");
            File.WriteAllLines(sessionFile,
            [
                $"{{\"timestamp\":\"{t1}\",\"cwd\":\"F:\\\\source\\\\Agent_Proxy_Hub\",\"message\":{{\"id\":\"m1\",\"model\":\"claude-sonnet-4-5\",\"content\":[{{\"type\":\"tool_use\",\"name\":\"Read\"}}],\"usage\":{{\"input_tokens\":1000,\"cache_read_input_tokens\":2000,\"output_tokens\":200}}}}}}",
                $"{{\"timestamp\":\"{t2}\",\"cwd\":\"F:\\\\source\\\\Agent_Proxy_Hub\",\"message\":{{\"id\":\"m2\",\"model\":\"claude-sonnet-4-5\",\"content\":[{{\"type\":\"tool_use\",\"name\":\"Edit\"}},{{\"type\":\"tool_use\",\"name\":\"Bash\"}}],\"usage\":{{\"input_tokens\":2500,\"cache_read_input_tokens\":15000,\"output_tokens\":500}}}}}}"
            ]);

            var scanner = new SessionLogScanner(tempRoot);
            var stats = new UsageStatsService(scanner, new ModelPricingCatalog());
            stats.SyncNow();

            var dash = stats.QueryDashboard("all", "all", "all", 1, 20, []);
            Assert.NotEmpty(dash.WorkspaceBreakdown);
            Assert.Contains(dash.WorkspaceBreakdown, w => w.Workspace.Contains("Agent_Proxy_Hub", StringComparison.OrdinalIgnoreCase) && w.Requests == 2);

            var audit = stats.GetConversationAudit("claude:conv-audit-99");
            Assert.NotNull(audit);
            Assert.Equal(2, audit!.TotalTurns);
            Assert.Equal(17500, audit.PeakContextTokens);
            Assert.True(audit.ContextGrowthRatio > 4.0);
            Assert.Contains(audit.ToolBreakdown, t => t.ToolName == "Read" && t.Calls == 1);
            Assert.Contains(audit.ToolBreakdown, t => t.ToolName == "Edit" && t.Calls == 1);
            Assert.Contains(audit.ToolBreakdown, t => t.ToolName == "Bash" && t.Calls == 1);
        }
        finally
        {
            if (Directory.Exists(tempRoot)) Directory.Delete(tempRoot, true);
        }
    }

    [Fact]
    public void TakeoverInspectAll_CachesSnapshotForFastOverview_And_InvalidatesOnChange()
    {
        string tempRoot = Path.Combine(Path.GetTempPath(), $"aph_cache_{Guid.NewGuid():N}");
        Directory.CreateDirectory(tempRoot);
        try
        {
            int procCalls = 0;
            var svc = new AppProxyTakeoverService(tempRoot, tempRoot, tempRoot, _ =>
            {
                Interlocked.Increment(ref procCalls);
                return false;
            }, forceMacOs: false);

            var seats = new HubStateStore(tempRoot).LoadOrCreateDefault().Seats;
            var r1 = svc.InspectAll(seats);
            int callsAfterFirst = procCalls;
            var r2 = svc.InspectAll(seats);

            Assert.Equal(22, r1.Count);
            Assert.Equal(22, r2.Count);
            Assert.Equal(callsAfterFirst, procCalls); // 第二次命中 2.5s 短缓存，零额外进程扫描

            svc.InvalidateCache();
            _ = svc.InspectAll(seats);
            Assert.True(procCalls > callsAfterFirst);
        }
        finally
        {
            if (Directory.Exists(tempRoot)) Directory.Delete(tempRoot, true);
        }
    }

    [Fact]
    public async Task MixedProxyServer_FallbackNodeId_TakesOverWhenPrimaryDown_And_ReportsEffectiveNode()
    {
        using var echo = new TcpListener(IPAddress.Loopback, 0);
        echo.Start();
        int echoPort = ((IPEndPoint)echo.LocalEndpoint).Port;
        _ = Task.Run(async () =>
        {
            while (true)
            {
                TcpClient c;
                try { c = await echo.AcceptTcpClientAsync(); }
                catch { break; }
                _ = Task.Run(async () =>
                {
                    using (c)
                    using (var s = c.GetStream())
                    {
                        var buf = new byte[128];
                        int n = await s.ReadAsync(buf);
                        if (n > 0) await s.WriteAsync(buf.AsMemory(0, n));
                    }
                });
            }
        });

        using var fallbackSocks = new TcpListener(IPAddress.Loopback, 0);
        fallbackSocks.Start();
        int fbPort = ((IPEndPoint)fallbackSocks.LocalEndpoint).Port;
        _ = Task.Run(async () =>
        {
            while (true)
            {
                TcpClient c;
                try { c = await fallbackSocks.AcceptTcpClientAsync(); }
                catch { break; }
                _ = Task.Run(() => HandleMockSocks5Async(c, "fbU", "fbP"));
            }
        });

        int deadPort = GetFreeTcpPort();
        var nicMgr = new PhysicalNicManager();
        var dns = new CleanDnsResolver(nicMgr);
        var connector = new UpstreamConnector(nicMgr, dns);
        using var server = new MixedProxyServer(connector);

        var primaryDead = new ProxyNode { Id = "n-dead", Name = "PrimaryDead", Protocol = ProxyProtocol.SOCKS5, Host = "127.0.0.1", Port = deadPort, Enabled = true };
        var fallbackOk = new ProxyNode { Id = "n-fb", Name = "FallbackHealthy", Protocol = ProxyProtocol.SOCKS5, Host = "127.0.0.1", Port = fbPort, Username = "fbU", Password = "fbP", Enabled = true };
        int seatPort = GetFreeTcpPort();
        var seat = new AppSeat
        {
            Id = "fb-seat",
            Name = "FallbackApp",
            LocalPort = seatPort,
            BoundNodeId = primaryDead.Id,
            FallbackNodeId = fallbackOk.Id,
            Enabled = true,
            KillSwitchEnabled = true,
            AllowSameGroupFailover = false
        };
        server.UpdateTopology([seat], [primaryDead, fallbackOk], new IsolationSettings { GlobalKillSwitch = true });

        using (var client = new TcpClient())
        {
            await client.ConnectAsync(IPAddress.Loopback, seatPort);
            using var s = client.GetStream();
            await s.WriteAsync(Encoding.ASCII.GetBytes($"CONNECT 127.0.0.1:{echoPort} HTTP/1.1\r\nHost: 127.0.0.1:{echoPort}\r\n\r\n"));
            var respBuf = new byte[128];
            int rn = await s.ReadAsync(respBuf);
            Assert.Contains("200 Connection Established", Encoding.ASCII.GetString(respBuf, 0, rn));

            await s.WriteAsync("fallback-echo-ok"u8.ToArray());
            var back = new byte[64];
            int bn = await s.ReadAsync(back);
            Assert.Equal("fallback-echo-ok", Encoding.UTF8.GetString(back, 0, bn));
        }

        var snap = server.GetTrafficSnapshots().First(x => x.SeatId == "fb-seat");
        Assert.Equal("PrimaryDead", snap.BoundNodeName);
        Assert.Equal("FallbackHealthy", snap.EffectiveNodeName);
        Assert.True(snap.BytesTx > 0 && snap.BytesRx > 0);
    }

    [Fact]
    public void StorageMaintenanceService_CleansUnusedTempAndBackups_PreservingStateAndActiveBackups()
    {
        string tempRoot = Path.Combine(Path.GetTempPath(), $"aph_maint_{Guid.NewGuid():N}");
        string hubDir = Path.Combine(tempRoot, ".agent-proxy-hub");
        string bakDir = Path.Combine(hubDir, "takeover-backups");
        Directory.CreateDirectory(bakDir);

        try
        {
            string stateFile = Path.Combine(hubDir, "state.json");
            File.WriteAllText(stateFile, "{}");
            string staleTmp = Path.Combine(hubDir, "state.json.tmp");
            File.WriteAllText(staleTmp, "partial");
            string activeBak = Path.Combine(bakDir, "windsurf.json.bak");
            File.WriteAllText(activeBak, "keep");
            string unusedBak = Path.Combine(bakDir, "zed.json.bak");
            File.WriteAllText(unusedBak, "stale-backup-payload");

            var maint = new StorageMaintenanceService(tempRoot);
            var before = maint.GetStorageStats();
            Assert.Equal(2, before.TakeoverBackupCount);
            Assert.Equal(1, before.TempFileCount);

            var res = maint.CleanupRedundantFiles(["windsurf"]);
            Assert.Equal(2, res.RemovedFiles);
            Assert.True(File.Exists(stateFile));
            Assert.True(File.Exists(activeBak));
            Assert.False(File.Exists(staleTmp));
            Assert.False(File.Exists(unusedBak));
        }
        finally
        {
            if (Directory.Exists(tempRoot)) Directory.Delete(tempRoot, true);
        }
    }

    private sealed class MockOverviewHttpHandler : HttpMessageHandler
    {
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            string body = request.RequestUri?.AbsolutePath switch
            {
                "/api/overview" => """
                    {"project":{"version":"0.8.9"},"os":"win","memoryMb":42.5,"lockedNic":{"name":"以太网","iPv4Address":"192.168.5.16"},"nodes":[{"id":"n1"}],"seats":[{"id":"claude","localPort":17891,"enabled":true,"boundNodeId":"n1","fallbackNodeId":"n2"}]}
                    """,
                _ => "{}"
            };
            return Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK)
            {
                Content = new StringContent(body, Encoding.UTF8, "application/json")
            });
        }
    }

    [Fact]
    public async Task AphCliRunner_FormatsStatusAndSeatsJsonCorrectly()
    {
        using var mockHttp = new HttpClient(new MockOverviewHttpHandler());
        using var swOut = new StringWriter();
        using var swErr = new StringWriter();

        int codeStatus = await AgentProxyHub.Cli.AphCliRunner.RunAsync(["status", "--json", "--port", "17899"], swOut, swErr, mockHttp);
        Assert.Equal(0, codeStatus);
        string statusOut = swOut.ToString();
        Assert.Contains("\"version\": \"0.8.9\"", statusOut);
        Assert.Contains("\"activeSeats\": 1", statusOut);

        using var swSeats = new StringWriter();
        int codeSeats = await AgentProxyHub.Cli.AphCliRunner.RunAsync(["seats"], swSeats, swErr, mockHttp);
        Assert.Equal(0, codeSeats);
        Assert.Contains("claude", swSeats.ToString());
        Assert.Contains("fallback=n2", swSeats.ToString());
    }

    [Fact]
    public async Task HubWebSocket_LoopbackEndpoint_StreamsOverviewSnapshot()
    {
        int port = GetFreeTcpPort();
        string tmpHome = Path.Combine(Path.GetTempPath(), $"aph_ws_test_{Guid.NewGuid():N}");
        Directory.CreateDirectory(tmpHome);
        string? prevHome = Environment.GetEnvironmentVariable("AGENT_PROXY_HUB_HOME");
        Environment.SetEnvironmentVariable("AGENT_PROXY_HUB_HOME", tmpHome);
        var app = AgentProxyHub.Host.HubHostFactory.BuildApp([$"--verify-port={port}"]);
        Environment.SetEnvironmentVariable("AGENT_PROXY_HUB_HOME", prevHome);
        await app.StartAsync();
        try
        {
            using var ws = new System.Net.WebSockets.ClientWebSocket();
            ws.Options.Proxy = new WebProxy(); // 绕过运行环境中可能继承的 HTTP_PROXY
            using var cts = new CancellationTokenSource(TimeSpan.FromSeconds(10));
            await ws.ConnectAsync(new Uri($"ws://127.0.0.1:{port}/ws/events"), cts.Token);

            var buf = new byte[65536];
            var ms = new MemoryStream();
            System.Net.WebSockets.WebSocketReceiveResult result;
            do
            {
                result = await ws.ReceiveAsync(buf, cts.Token);
                ms.Write(buf, 0, result.Count);
            }
            while (!result.EndOfMessage);

            string payload = Encoding.UTF8.GetString(ms.ToArray());
            var node = JsonNode.Parse(payload)?.AsObject();
            Assert.NotNull(node);
            Assert.Equal("overview", node!["type"]?.GetValue<string>());
            Assert.Equal(ProjectMetadata.Version, node["data"]?["project"]?["version"]?.GetValue<string>());
            Assert.Equal(22, node["data"]?["seats"]?.AsArray().Count);

            await ws.CloseAsync(System.Net.WebSockets.WebSocketCloseStatus.NormalClosure, "done", cts.Token);
        }
        finally
        {
            using var stopCts = new CancellationTokenSource(TimeSpan.FromSeconds(4));
            try { await app.StopAsync(stopCts.Token); } catch { }
            await app.DisposeAsync();
            try { Directory.Delete(tmpHome, true); } catch { }
        }
    }

    [Fact]
    public void HubEventLogger_PreloadsRecentEntriesFromDailyLogFileOnStartup()
    {
        string tempLogDir = Path.Combine(Path.GetTempPath(), $"aph_log_preload_{Guid.NewGuid():N}");
        Directory.CreateDirectory(tempLogDir);
        try
        {
            string logPath = Path.Combine(tempLogDir, $"hub-{DateTime.Now:yyyyMMdd}.log");
            File.WriteAllLines(logPath,
            [
                "2026-11-28 02:10:00.123 +08:00 [INFO] [SYSTEM] 历史启动事件一",
                "2026-11-28 02:11:00.456 +08:00 [WARN] [GUARD] Bearer secret-xyz 已脱敏测试"
            ]);

            var logger = new AgentProxyHub.Core.Diagnostics.HubEventLogger(tempLogDir);
            var list = logger.Query(limit: 20);
            Assert.Equal(2, list.Count);
            Assert.Equal("GUARD", list[0].Category);
            Assert.Contains("Bearer [REDACTED]", list[0].Message);
            Assert.Equal("SYSTEM", list[1].Category);
            Assert.Equal("历史启动事件一", list[1].Message);
        }
        finally
        {
            if (Directory.Exists(tempLogDir)) Directory.Delete(tempLogDir, true);
        }
    }

    [Fact]
    public async Task NodeHealthChecker_VerifyNode_EnforcesHardTimeoutWhenUpstreamHangs()
    {
        using var blackholeListener = new TcpListener(IPAddress.Loopback, 0);
        blackholeListener.Start();
        int port = ((IPEndPoint)blackholeListener.LocalEndpoint).Port;

        using var cts = new CancellationTokenSource(TimeSpan.FromSeconds(15));
        _ = Task.Run(async () =>
        {
            var heldSockets = new List<Socket>();
            try
            {
                while (!cts.IsCancellationRequested)
                {
                    var sock = await blackholeListener.AcceptSocketAsync(cts.Token);
                    heldSockets.Add(sock);
                }
            }
            catch { }
            finally
            {
                foreach (var s in heldSockets) { try { s.Dispose(); } catch { } }
            }
        }, cts.Token);

        var nic = new PhysicalNicManager();
        var dns = new CleanDnsResolver(nic);
        var connector = new UpstreamConnector(nic, dns);
        var checker = new NodeHealthChecker(connector);
        var deadNode = new ProxyNode
        {
            Id = "hang-node",
            Name = "BlackholeUpstream",
            Protocol = ProxyProtocol.SOCKS5,
            Host = "127.0.0.1",
            Port = port
        };

        var sw = System.Diagnostics.Stopwatch.StartNew();
        var res = await checker.VerifyNodeAsync(deadNode, new IsolationSettings { EnableIpv6 = false });
        sw.Stop();

        Assert.Equal("offline", res.Status);
        Assert.InRange(sw.ElapsedMilliseconds, 100, 7500);
        Assert.NotNull(res.LastCheckedAt);
    }

    [Fact]
    public async Task NodeHealthChecker_RunSilentPatrolAsync_ChecksNodesWithBoundedConcurrency()
    {
        int port = GetFreeTcpPort();
        var nic = new PhysicalNicManager();
        var dns = new CleanDnsResolver(nic);
        var connector = new UpstreamConnector(nic, dns);
        var checker = new NodeHealthChecker(connector);

        var nodes = new List<ProxyNode>
        {
            new() { Id = "phy", Name = "Direct", Protocol = ProxyProtocol.DIRECT_PHYSICAL, Host = "127.0.0.1", Port = 0, Enabled = true },
            new() { Id = "dis", Name = "Disabled", Protocol = ProxyProtocol.SOCKS5, Host = "127.0.0.1", Port = port, Enabled = false },
            new() { Id = "n1", Name = "Closed1", Protocol = ProxyProtocol.SOCKS5, Host = "127.0.0.1", Port = port, Enabled = true },
            new() { Id = "n2", Name = "Closed2", Protocol = ProxyProtocol.SOCKS5, Host = "127.0.0.1", Port = port, Enabled = true }
        };

        var (checkedCount, onlineCount, offlineCount) = await checker.RunSilentPatrolAsync(
            nodes,
            new IsolationSettings { EnableIpv6 = false },
            null);

        Assert.Equal(2, checkedCount);
        Assert.Equal(0, onlineCount);
        Assert.Equal(2, offlineCount);
        Assert.Equal("offline", nodes[2].Status);
        Assert.Equal("offline", nodes[3].Status);
        Assert.Equal("unverified", nodes[0].Status);
        Assert.Equal("unverified", nodes[1].Status);
    }

    [Fact]
    public void PortIsolation_SidecarBaseSeparateFromInstances_And_OccupiedSeatDoesNotBreakOthers()
    {
        Assert.True(SingBoxSidecarManager.BridgePortBase >= AppInstanceManager.InstancePortBase + 100);

        using var occupied = new TcpListener(IPAddress.Loopback, 0);
        occupied.Start();
        int occupiedPort = ((IPEndPoint)occupied.LocalEndpoint).Port;
        int freePort = GetFreeTcpPort();

        var nic = new PhysicalNicManager();
        var dns = new CleanDnsResolver(nic);
        var connector = new UpstreamConnector(nic, dns);
        using var server = new MixedProxyServer(connector);

        var seatBlocked = new AppSeat { Id = "s-conflict", Name = "ConflictSeat", LocalPort = occupiedPort, BoundNodeId = "direct-phy", Enabled = true };
        var seatOk = new AppSeat { Id = "s-ok", Name = "OkSeat", LocalPort = freePort, BoundNodeId = "direct-phy", Enabled = true };
        var direct = new ProxyNode { Id = "direct-phy", Protocol = ProxyProtocol.DIRECT_PHYSICAL, Host = "physical-nic", Enabled = true };

        // 冲突端口不应抛异常中断其余席位监听
        server.UpdateTopology([seatBlocked, seatOk], [direct], new IsolationSettings { EnableIpv6 = false });
        Assert.Null(server.GetBoundPort("s-conflict"));
        Assert.Equal(freePort, server.GetBoundPort("s-ok"));
    }

    [Fact]
    public async Task LoopbackSecurityGuard_BlocksCrossOriginGetAndWebSocket()
    {
        Assert.False(LoopbackSecurityGuard.IsAllowedRequest("127.0.0.1:17880", "GET", "https://evil.example", isApiRoute: true));
        Assert.False(LoopbackSecurityGuard.IsAllowedRequest("127.0.0.1:17880", "GET", "null", isApiRoute: true));
        Assert.True(LoopbackSecurityGuard.IsAllowedRequest("127.0.0.1:17880", "GET", "http://127.0.0.1:17880", isApiRoute: true));

        int port = GetFreeTcpPort();
        string tmpHome = Path.Combine(Path.GetTempPath(), $"aph_guard_test_{Guid.NewGuid():N}");
        Directory.CreateDirectory(tmpHome);
        string? prevHome = Environment.GetEnvironmentVariable("AGENT_PROXY_HUB_HOME");
        Environment.SetEnvironmentVariable("AGENT_PROXY_HUB_HOME", tmpHome);
        var app = AgentProxyHub.Host.HubHostFactory.BuildApp([$"--verify-port={port}"]);
        Environment.SetEnvironmentVariable("AGENT_PROXY_HUB_HOME", prevHome);
        await app.StartAsync();
        try
        {
            using var handler = new SocketsHttpHandler { UseProxy = false };
            using var http = new HttpClient(handler);
            using var req = new HttpRequestMessage(HttpMethod.Get, $"http://127.0.0.1:{port}/api/overview");
            req.Headers.Add("Origin", "https://attacker.invalid");
            using var resp = await http.SendAsync(req);
            Assert.Equal(HttpStatusCode.Forbidden, resp.StatusCode);

            using var ws = new System.Net.WebSockets.ClientWebSocket();
            ws.Options.Proxy = new WebProxy();
            ws.Options.SetRequestHeader("Origin", "https://attacker.invalid");
            await Assert.ThrowsAsync<System.Net.WebSockets.WebSocketException>(async () =>
                await ws.ConnectAsync(new Uri($"ws://127.0.0.1:{port}/ws/events"), CancellationToken.None));
        }
        finally
        {
            using var stopCts = new CancellationTokenSource(TimeSpan.FromSeconds(4));
            try { await app.StopAsync(stopCts.Token); } catch { }
            await app.DisposeAsync();
            try { Directory.Delete(tmpHome, true); } catch { }
        }
    }

    [Fact]
    public void CredentialVault_UnprotectDoesNotOverwriteMissingKey_And_ProtectBacksUpCorruptKey()
    {
        string tmpDir = Path.Combine(Path.GetTempPath(), $"aph_vault_prot_{Guid.NewGuid():N}");
        Directory.CreateDirectory(tmpDir);
        try
        {
            var vault = new AgentProxyHub.Core.Storage.CredentialVault(tmpDir);
            string keyPath = Path.Combine(tmpDir, ".vault.key");

            // 1. 无密钥时 Unprotect 不得创建 .vault.key
            Assert.Equal(string.Empty, vault.Unprotect("enc:v1:invalidciphertext"));
            Assert.False(File.Exists(keyPath));

            // 2. 损坏的密钥文件在 Protect 时必须先备份为 .corrupt-*.bak 再生成新密钥
            File.WriteAllBytes(keyPath, [1, 2, 3, 4, 5]);
            string? protectedVal = vault.Protect("my-secret-value");
            Assert.NotNull(protectedVal);
            Assert.StartsWith(AgentProxyHub.Core.Storage.CredentialVault.CipherPrefix, protectedVal!);
            Assert.Equal("my-secret-value", vault.Unprotect(protectedVal));

            string[] corruptBackups = Directory.GetFiles(tmpDir, ".vault.key.corrupt-*.bak");
            Assert.Single(corruptBackups);
        }
        finally
        {
            if (Directory.Exists(tmpDir)) Directory.Delete(tmpDir, true);
        }
    }

    [Fact]
    public void StorageMaintenanceService_CleansBackupJsonAndBak_PreservingActiveBackups()
    {
        string tempRoot = Path.Combine(Path.GetTempPath(), $"aph_maint_json_{Guid.NewGuid():N}");
        string hubDir = Path.Combine(tempRoot, ".agent-proxy-hub");
        string bakDir = Path.Combine(hubDir, "takeover-backups");
        Directory.CreateDirectory(bakDir);

        try
        {
            File.WriteAllText(Path.Combine(hubDir, "state.json"), "{}");
            string activeCursor = Path.Combine(bakDir, "cursor.backup.json");
            File.WriteAllText(activeCursor, "{}");
            string staleZed = Path.Combine(bakDir, "zed.backup.json");
            File.WriteAllText(staleZed, "{}");
            string staleAgy = Path.Combine(bakDir, "agy-run-launch.ps1.bak");
            File.WriteAllText(staleAgy, "# bak");

            var maint = new StorageMaintenanceService(tempRoot);
            var res = maint.CleanupRedundantFiles(["cursor"]);
            Assert.Equal(2, res.RemovedFiles);
            Assert.True(File.Exists(activeCursor));
            Assert.False(File.Exists(staleZed));
            Assert.False(File.Exists(staleAgy));
        }
        finally
        {
            if (Directory.Exists(tempRoot)) Directory.Delete(tempRoot, true);
        }
    }

    [Fact]
    public void SubscriptionSyncEngine_LocksNodesReferencedByFallbackOrInstances()
    {
        var fallbackNode = new ProxyNode
        {
            Id = "n-fb",
            Name = "Fallback-HK",
            Protocol = ProxyProtocol.SOCKS5,
            Host = "1.1.1.2",
            Port = 1080,
            SourceSubscriptionId = "sub-1"
        };
        var instNode = new ProxyNode
        {
            Id = "n-inst",
            Name = "Instance-JP",
            Protocol = ProxyProtocol.SOCKS5,
            Host = "2.2.2.2",
            Port = 1080,
            SourceSubscriptionId = "sub-1"
        };
        var unusedNode = new ProxyNode
        {
            Id = "n-unused",
            Name = "Unused-US",
            Protocol = ProxyProtocol.SOCKS5,
            Host = "3.3.3.3",
            Port = 1080,
            SourceSubscriptionId = "sub-1"
        };

        var sub = new SubscriptionSource { Id = "sub-1", Name = "TestSub", Group = "G1", Url = "https://example.com/sub" };
        var doc = new HubStateDocument
        {
            Subscriptions = [sub],
            Nodes = [fallbackNode, instNode, unusedNode],
            Seats =
            [
                new AppSeat { Id = "claude", Name = "Claude", LocalPort = 17891, BoundNodeId = "other", FallbackNodeId = "n-fb" }
            ],
            Instances =
            [
                new ManagedAppInstance { Id = "inst-1", BaseSeatId = "cursor", Name = "Work", ProfileDir = "/tmp/p", LocalPort = 17920, BoundNodeId = "n-inst" }
            ]
        };

        var diff = SubscriptionSyncEngine.MergeParsedNodes(doc, sub, []);
        Assert.Equal(1, diff.RemovedCount);
        Assert.Equal(2, diff.DriftCount);
        Assert.DoesNotContain(doc.Nodes, n => n.Id == "n-unused");
        Assert.Contains("[快照锁定]", fallbackNode.Name);
        Assert.Contains("[快照锁定]", instNode.Name);
        Assert.True(doc.Seats[0].HasNodeDrift);
    }

    [Fact]
    public void JsoncPatcher_And_Takeover_PreserveCommentsAndRemoveCreatedEmptyFiles()
    {
        string tempRoot = Path.Combine(Path.GetTempPath(), $"aph_jsonc_{Guid.NewGuid():N}");
        Directory.CreateDirectory(tempRoot);
        try
        {
            string cursorUserDir = Path.Combine(tempRoot, "Cursor", "User");
            Directory.CreateDirectory(cursorUserDir);
            string cursorSettings = Path.Combine(cursorUserDir, "settings.json");

            const string originalJsonc = """
                {
                  // 用户界面字体注释必须保留
                  "editor.fontSize": 15, /* 行尾块注释 */
                  "workbench.colorTheme": "Dark+"
                }
                """;
            File.WriteAllText(cursorSettings, originalJsonc);

            var svc = new AppProxyTakeoverService(tempRoot, tempRoot, tempRoot, _ => false, forceMacOs: false);
            var cursorSeat = new AppSeat { Id = "cursor", Name = "Cursor", LocalPort = 17894 };

            var (okOn, _, stOn) = svc.SetTakeover(cursorSeat, true);
            Assert.True(okOn);
            Assert.True(stOn.IsTakenOver);

            string takenText = File.ReadAllText(cursorSettings);
            Assert.Contains("// 用户界面字体注释必须保留", takenText);
            Assert.Contains("/* 行尾块注释 */", takenText);
            Assert.Contains("http://127.0.0.1:17894", takenText);

            var (okOff, _, stOff) = svc.SetTakeover(cursorSeat, false);
            Assert.True(okOff);
            Assert.False(stOff.IsTakenOver);

            string restoredText = File.ReadAllText(cursorSettings);
            Assert.Contains("// 用户界面字体注释必须保留", restoredText);
            Assert.Contains("/* 行尾块注释 */", restoredText);
            Assert.DoesNotContain("http.proxy", restoredText);

            // 验证原本不存在的 settings.json 在还原后会被自动清理，不留空文件
            var zedSeat = new AppSeat { Id = "zed", Name = "Zed", LocalPort = 17909 };
            string zedPath = Path.Combine(tempRoot, ".config", "zed", "settings.json");
            Assert.False(File.Exists(zedPath));
            Assert.True(svc.SetTakeover(zedSeat, true).Ok);
            Assert.True(File.Exists(zedPath));
            Assert.True(svc.SetTakeover(zedSeat, false).Ok);
            Assert.False(File.Exists(zedPath));
        }
        finally
        {
            if (Directory.Exists(tempRoot)) Directory.Delete(tempRoot, true);
        }
    }

    [Fact]
    public void ProxyNodeImporter_ParsesMultiLevelNestedYamlHeaders()
    {
        const string clashYaml = """
            proxies:
              - name: "US-VLESS-WS-MultiIndent"
                type: vless
                server: ws.example.com
                port: 443
                uuid: 11111111-2222-3333-4444-555555555555
                tls: true
                network: ws
                ws-opts:
                  path: /api/v1 # inline comment
                  headers:
                    Host: cdn.custom.example.com
            """;

        var res = ProxyNodeImporter.Parse(clashYaml, ProxyProtocol.SOCKS5, "WS订阅");
        Assert.Equal(1, res.ValidCount);
        var node = res.Items[0].Node!;
        Assert.Equal("ws", node.Extra?["type"]);
        Assert.Equal("/api/v1", node.Extra?["path"]);
        Assert.Equal("cdn.custom.example.com", node.Extra?["host"]);
    }

    [Fact]
    public async Task MixedProxyServer_PlainHttpProxy_InjectsConnectionClose_And_ForwardsCoalescedBody()
    {
        using var targetListener = new TcpListener(IPAddress.Loopback, 0);
        targetListener.Start();
        int targetPort = ((IPEndPoint)targetListener.LocalEndpoint).Port;

        var receivedTcs = new TaskCompletionSource<string>();
        var acceptTask = Task.Run(async () =>
        {
            using var srv = await targetListener.AcceptTcpClientAsync();
            using var ns = srv.GetStream();
            var buf = new byte[4096];
            using var ms = new MemoryStream();
            srv.ReceiveTimeout = 2000;
            while (true)
            {
                int n = await ns.ReadAsync(buf);
                if (n <= 0) break;
                ms.Write(buf, 0, n);
                string cur = Encoding.UTF8.GetString(ms.ToArray());
                if (cur.Contains("hello-body", StringComparison.Ordinal))
                {
                    receivedTcs.TrySetResult(cur);
                    break;
                }
            }
            await ns.WriteAsync("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK"u8.ToArray());
        });

        var nic = new PhysicalNicManager();
        var dns = new CleanDnsResolver(nic);
        var connector = new UpstreamConnector(nic, dns);
        using var server = new MixedProxyServer(connector);
        int proxyPort = GetFreeTcpPort();
        var seat = new AppSeat { Id = "http-plain", Name = "HttpPlain", LocalPort = proxyPort, BoundNodeId = "direct-phy", Enabled = true };
        var direct = new ProxyNode { Id = "direct-phy", Protocol = ProxyProtocol.DIRECT_PHYSICAL, Host = "physical-nic", Enabled = true };
        server.UpdateTopology([seat], [direct], new IsolationSettings { EnableIpv6 = false });

        using var client = new TcpClient();
        await client.ConnectAsync(IPAddress.Loopback, proxyPort);
        using var cs = client.GetStream();
        string rawReq = $"POST http://127.0.0.1:{targetPort}/submit HTTP/1.1\r\nHost: 127.0.0.1:{targetPort}\r\nProxy-Connection: keep-alive\r\nContent-Length: 10\r\n\r\nhello-body";
        await cs.WriteAsync(Encoding.ASCII.GetBytes(rawReq));
        await cs.FlushAsync();

        string upstreamReceived = await receivedTcs.Task.WaitAsync(TimeSpan.FromSeconds(5));
        await acceptTask.WaitAsync(TimeSpan.FromSeconds(5));

        Assert.Contains("POST /submit HTTP/1.1", upstreamReceived);
        Assert.Contains("Connection: close", upstreamReceived);
        Assert.DoesNotContain("Proxy-Connection:", upstreamReceived);
        Assert.EndsWith("hello-body", upstreamReceived);
    }

    [Fact]
    public async Task ShadowsocksAeadStream_ReusedCipher_RoundTripsMultipleChunksCleanly()
    {
        using var pipe = new MemoryStream();
        byte[] payloadA = Encoding.UTF8.GetBytes("First chunk of OpenAI/Claude stream payload.");
        byte[] payloadB = new byte[20000];
        Random.Shared.NextBytes(payloadB);

        var innerA = new DuplexPipeStream();
        var writer = new ShadowsocksAeadStream(innerA.WriterView, "chacha20-ietf-poly1305", "ss-pass-071");
        var reader = new ShadowsocksAeadStream(innerA.ReaderView, "chacha20-ietf-poly1305", "ss-pass-071");

        await writer.WriteAsync(payloadA);
        await writer.WriteAsync(payloadB);
        await writer.FlushAsync();

        byte[] readBack = new byte[payloadA.Length + payloadB.Length];
        await UpstreamConnector.ReadExactAsync(reader, readBack, CancellationToken.None);

        Assert.Equal(payloadA, readBack[..payloadA.Length]);
        Assert.Equal(payloadB, readBack[payloadA.Length..]);
        await writer.DisposeAsync();
        await reader.DisposeAsync();
    }

    [Fact]
    public async Task SingBoxSidecarManager_Modern114AndLegacy111Schemas_ValidateCleanly()
    {
        Assert.True(SingBoxSidecarManager.IsModernSingBoxVersion("1.14.4"));
        Assert.True(SingBoxSidecarManager.IsModernSingBoxVersion("v1.12.0"));
        Assert.False(SingBoxSidecarManager.IsModernSingBoxVersion("1.11.10"));

        string validKeyA = Convert.ToBase64String(Enumerable.Range(1, 32).Select(i => (byte)i).ToArray());
        string validKeyB = Convert.ToBase64String(Enumerable.Range(33, 32).Select(i => (byte)i).ToArray());
        string validRealityPbk = Convert.ToBase64String(Enumerable.Range(65, 32).Select(i => (byte)i).ToArray())
            .TrimEnd('=').Replace('+', '-').Replace('/', '_');

        var l2Nodes = new List<ProxyNode>
        {
            new()
            {
                Id = "n-vless-reality",
                Name = "VLESS-Reality",
                Protocol = ProxyProtocol.VLESS,
                Host = "1.2.3.4",
                Port = 8443,
                Username = "11111111-2222-3333-4444-555555555555",
                Sni = "www.apple.com",
                Extra = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase)
                {
                    ["security"] = "reality",
                    ["pbk"] = validRealityPbk,
                    ["sid"] = "abcd",
                    ["flow"] = "xtls-rprx-vision",
                    ["fp"] = "chrome",
                    ["packetEncoding"] = "xudp"
                }
            },
            new()
            {
                Id = "n-vless-ws",
                Name = "VLESS-WS-EarlyData",
                Protocol = ProxyProtocol.VLESS,
                Host = "ws.example.com",
                Port = 443,
                Username = "11111111-2222-3333-4444-555555555555",
                Sni = "ws.example.com",
                Extra = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase)
                {
                    ["security"] = "tls",
                    ["type"] = "ws",
                    ["path"] = "/ray?ed=2048",
                    ["host"] = "cdn.example.com",
                    ["alpn"] = "http/1.1"
                }
            },
            new()
            {
                Id = "n-vless-hu",
                Name = "VLESS-HttpUpgrade",
                Protocol = ProxyProtocol.VLESS,
                Host = "hu.example.com",
                Port = 443,
                Username = "11111111-2222-3333-4444-555555555555",
                Sni = "hu.example.com",
                Extra = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase)
                {
                    ["security"] = "tls",
                    ["type"] = "httpupgrade",
                    ["path"] = "/hu",
                    ["host"] = "hu.example.com"
                }
            },
            new()
            {
                Id = "n-hy2",
                Name = "Hy2",
                Protocol = ProxyProtocol.HYSTERIA2,
                Host = "hy2.example.com",
                Port = 443,
                Password = "hy2-password",
                Sni = "hy2.example.com"
            },
            new()
            {
                Id = "n-tuic",
                Name = "TUIC",
                Protocol = ProxyProtocol.TUIC,
                Host = "tuic.example.com",
                Port = 443,
                Username = "11111111-2222-3333-4444-555555555555",
                Password = "tuic-password",
                Sni = "tuic.example.com"
            },
            new()
            {
                Id = "n-wg",
                Name = "WG-Endpoint",
                Protocol = ProxyProtocol.WIREGUARD,
                Host = "wg.example.com",
                Port = 51820,
                Password = validKeyA,
                Extra = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase)
                {
                    ["publickey"] = validKeyB,
                    ["address"] = "10.0.0.2/32",
                    ["mtu"] = "1280"
                }
            }
        };

        var (modernJson, _) = SingBoxSidecarManager.BuildBridgeConfigJson(
            l2Nodes, "Ethernet", new IsolationSettings { EnableIpv6 = false, DohServerIp = "223.5.5.5" }, basePort: 18600, modernSchema: true);

        Assert.Contains("\"type\": \"udp\"", modernJson);
        Assert.Contains("\"default_domain_resolver\"", modernJson);
        Assert.Contains("\"endpoints\"", modernJson);
        Assert.DoesNotContain("\"domain_strategy\"", modernJson);
        Assert.Contains("\"packet_encoding\": \"xudp\"", modernJson);
        Assert.Contains("\"path\": \"/ray\"", modernJson);
        Assert.Contains("\"max_early_data\": 2048", modernJson);
        Assert.Contains("\"early_data_header_name\": \"Sec-WebSocket-Protocol\"", modernJson);
        Assert.Contains("\"type\": \"httpupgrade\"", modernJson);

        var (legacyJson, _) = SingBoxSidecarManager.BuildBridgeConfigJson(
            l2Nodes, "Ethernet", new IsolationSettings { EnableIpv6 = false }, basePort: 18700, modernSchema: false);
        Assert.Contains("\"detour\": \"direct\"", legacyJson);
        Assert.DoesNotContain("\"endpoints\"", legacyJson);

        string? installedBin = new SingBoxSidecarManager().ResolveBinaryPath();
        if (!string.IsNullOrWhiteSpace(installedBin) && File.Exists(installedBin))
        {
            string tmpCfg = Path.Combine(Path.GetTempPath(), $"aph_sb_check_{Guid.NewGuid():N}.json");
            try
            {
                await File.WriteAllTextAsync(tmpCfg, modernJson, new UTF8Encoding(false));
                var psi = new System.Diagnostics.ProcessStartInfo(installedBin)
                {
                    UseShellExecute = false,
                    CreateNoWindow = true,
                    RedirectStandardError = true,
                    RedirectStandardOutput = true
                };
                psi.ArgumentList.Add("check");
                psi.ArgumentList.Add("-c");
                psi.ArgumentList.Add(tmpCfg);
                using var proc = System.Diagnostics.Process.Start(psi)!;
                string stderr = await proc.StandardError.ReadToEndAsync();
                string stdout = await proc.StandardOutput.ReadToEndAsync();
                await proc.WaitForExitAsync();
                Assert.True(proc.ExitCode == 0, $"sing-box check failed ({proc.ExitCode}): {stderr} {stdout}");
            }
            finally
            {
                if (File.Exists(tmpCfg)) File.Delete(tmpCfg);
            }
        }
    }

    [Fact]
    public async Task VerifyViaLocalSeatAsync_WithRelayChain_PreservesLandingNodeStatusOnRelayFailure()
    {
        int deadRelayPort = GetFreeTcpPort();
        var relayNode = new ProxyNode
        {
            Id = "relay-dead",
            Name = "DeadRelay",
            Protocol = ProxyProtocol.SOCKS5,
            Host = "127.0.0.1",
            Port = deadRelayPort,
            Enabled = true,
            Status = "online"
        };
        var landingNode = new ProxyNode
        {
            Id = "land-res-80",
            Name = "ResProxy80",
            Protocol = ProxyProtocol.SOCKS5,
            Host = "173.234.67.227",
            Port = 80,
            Enabled = true,
            Status = "online",
            ExitIp = "173.234.67.227",
            IspSummary = "物理直出连通"
        };

        var nic = new PhysicalNicManager();
        var dns = new CleanDnsResolver(nic);
        var connector = new UpstreamConnector(nic, dns);
        using var server = new MixedProxyServer(connector);
        int seatPort = GetFreeTcpPort();
        var seat = new AppSeat
        {
            Id = "chain-diag-seat",
            Name = "ChainDiag",
            LocalPort = seatPort,
            BoundNodeId = landingNode.Id,
            RelayNodeId = relayNode.Id,
            Enabled = true,
            KillSwitchEnabled = true,
            AllowSameGroupFailover = false
        };
        server.UpdateTopology([seat], [relayNode, landingNode], new IsolationSettings { GlobalKillSwitch = true });

        var checker = new NodeHealthChecker(connector);
        using var cts = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        var res = await checker.VerifyViaLocalSeatAsync(
            seat.Id,
            seatPort,
            landingNode,
            new IsolationSettings { GlobalKillSwitch = true },
            [("Probe", "https://127.0.0.1:1/")],
            cts.Token,
            relayNode);

        Assert.False(res.Ok);
        Assert.Contains("双跳全链路验真失败", res.Message);
        Assert.Contains("DeadRelay", res.Message);
        Assert.DoesNotContain("若为 HTTP 代理请改选 HTTP 协议", res.Message);
        Assert.Equal("online", landingNode.Status);
        Assert.Equal("物理直出连通", landingNode.IspSummary);
    }

    [Fact]
    public void SubscriptionTrafficParser_ShouldParseUserInfoHeadersAndSanitizeInfoNodes()
    {
        var headers = new Dictionary<string, IEnumerable<string>>(StringComparer.OrdinalIgnoreCase)
        {
            ["subscription-userinfo"] = ["upload=10737418240; download=96636764160; total=536870912000; expire=1805068800"]
        };

        var headerHint = SubscriptionTrafficParser.ParseSubscriptionUserInfoHeader(headers);
        Assert.Equal(536870912000L, headerHint.TotalBytes);
        Assert.Equal(536870912000L - (10737418240L + 96636764160L), headerHint.RemainingBytes);
        Assert.NotNull(headerHint.ExpireAt);

        var infoTraffic = new ProxyNode { Id = "i1", Name = "剩余流量：282.58 GB", Group = "批量导入池", Protocol = ProxyProtocol.SHADOWSOCKS };
        var infoReset = new ProxyNode { Id = "i2", Name = "距离下次重置剩余：18 天", Group = "批量导入池", Protocol = ProxyProtocol.SHADOWSOCKS };
        var infoExpire = new ProxyNode { Id = "i3", Name = "套餐到期：2027-03-15", Group = "批量导入池", Protocol = ProxyProtocol.SHADOWSOCKS };
        var realJp = new ProxyNode { Id = "r1", Name = "🇯🇵 日本01[直连]", Group = "批量导入池", Protocol = ProxyProtocol.VLESS };
        var realHk = new ProxyNode { Id = "r2", Name = "HK 香港B[BGP] 0.5x", Group = "批量导入池", Protocol = ProxyProtocol.SHADOWSOCKS };

        Assert.True(infoTraffic.IsInfoEntry);
        Assert.True(infoReset.IsInfoEntry);
        Assert.True(infoExpire.IsInfoEntry);
        Assert.False(realJp.IsInfoEntry);
        Assert.False(realHk.IsInfoEntry);

        var cards = SubscriptionTrafficParser.BuildTrafficPoolCards(
            [],
            [infoTraffic, infoReset, infoExpire, realJp, realHk],
            new DateTimeOffset(2026, 11, 28, 12, 0, 0, TimeSpan.FromHours(8)));

        var card = Assert.Single(cards);
        Assert.Equal("批量导入池", card.Name);
        Assert.Equal(2, card.NodeCount);
        Assert.Equal(3, card.InfoEntryCount);
        Assert.Equal(18, card.ResetInDays);
        Assert.NotNull(card.RemainingBytes);
        Assert.InRange(card.RemainingBytes!.Value / (1024.0 * 1024 * 1024), 282.5, 282.6);
        Assert.NotNull(card.ExpireAt);
        Assert.Equal("ok", card.Tone);
    }

    [Fact]
    public void CodexRateLimitsAndQuotaOverview_ShouldAdaptSingleWeeklyDualWindowsCreditsAndExpiry()
    {
        string tmp = Path.Combine(Path.GetTempPath(), $"aph_codex_rl_{Guid.NewGuid():N}.jsonl");
        try
        {
            var now = new DateTimeOffset(2026, 11, 28, 14, 0, 0, TimeSpan.FromHours(8));
            long futureReset = now.AddDays(4).AddHours(3).ToUnixTimeSeconds();
            long pastReset = now.AddHours(-2).ToUnixTimeSeconds();

            // 含一条有效 prolite 单周额度 + Credits 1499，以及一条后续限频空帧 (premium primary:null) 应被忽略
            File.WriteAllLines(tmp, [
                """{"timestamp":"2026-11-28T05:50:00Z","type":"turn_context","payload":{"model":"gpt-5.3-codex"}}""",
                """{"timestamp":"2026-11-28T05:51:00Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":5000},"last_token_usage":{"input_tokens":3000,"cached_input_tokens":1000,"output_tokens":500}},"rate_limits":{"limit_id":"codex","plan_type":"prolite","primary":{"used_percent":70,"window_minutes":10080,"resets_at":__RESET__},"secondary":null,"credits":{"has_credits":true,"unlimited":false,"balance":"1499.50"}}}}""".Replace("__RESET__", futureReset.ToString()),
                """{"timestamp":"2026-11-28T05:51:01Z","type":"event_msg","payload":{"type":"token_count","info":null,"rate_limits":{"limit_id":"premium","primary":null,"secondary":null,"credits":{"has_credits":false,"unlimited":false,"balance":"0"},"plan_type":"prolite"}}}"""
            ]);

            var (entries, rl) = SessionLogScanner.ParseCodexSessionWithRateLimit(tmp, "codex");
            Assert.Single(entries);
            Assert.NotNull(rl);
            Assert.Equal("prolite", rl!.PlanType);
            Assert.Equal(10080, rl.PrimaryWindowMinutes);
            Assert.Null(rl.SecondaryWindowMinutes);
            Assert.Equal(70, rl.PrimaryUsedPercent);
            Assert.Equal(1499.5, rl.CreditsBalance);

            // 验证多 Agent 聚合：Codex (prolite 单周 70% warn) + 第二个 Codex 实例 (过期 resets_at 应自动归零为 0%) + Antigravity
            var doc = new HubStateDocument
            {
                Seats =
                [
                    new AppSeat { Id = "codex", Name = "Codex", Enabled = true },
                    new AppSeat { Id = "agy", Name = "Antigravity", Enabled = true }
                ],
                Instances =
                [
                    new ManagedAppInstance { Id = "work1", BaseSeatId = "codex", Name = "工作号", LocalPort = 17920, Enabled = true }
                ],
                QuotaSettings = new QuotaBudgetSettings { DailyBudgetUsd = 10, MonthlyBudgetUsd = 100, WarnPercent = 65, CriticalPercent = 85 }
            };

            var rateLimits = new Dictionary<string, CodexRateLimitSnapshot>(StringComparer.OrdinalIgnoreCase)
            {
                ["codex"] = rl,
                ["codex:inst:work1"] = new CodexRateLimitSnapshot
                {
                    SeatKey = "codex:inst:work1",
                    Timestamp = now.AddHours(-5),
                    PlanType = "plus",
                    PrimaryWindowMinutes = 300,
                    PrimaryUsedPercent = 88,
                    PrimaryResetsAt = DateTimeOffset.FromUnixTimeSeconds(pastReset),
                    SecondaryWindowMinutes = 10080,
                    SecondaryUsedPercent = 12,
                    SecondaryResetsAt = now.AddDays(5)
                }
            };

            var scanner = new SessionLogScanner(Path.Combine(Path.GetTempPath(), $"empty_home_{Guid.NewGuid():N}"));
            var svc = new UsageStatsService(scanner, new ModelPricingCatalog());
            var agyEntry = new UsageLogEntry
            {
                Id = "agy-1",
                Timestamp = now.AddMinutes(-10),
                AppName = "Antigravity",
                Model = "claude-sonnet-4-5",
                EffectiveInputTokens = 1000,
                OutputTokens = 500,
                CostUsd = 1.25,
                CacheSavedUsd = 2.5,
                IsPriced = true
            };

            var overview = svc.BuildQuotaOverview(doc, [], null, now, [agyEntry], rateLimits);
            Assert.Equal(3, overview.ActiveAgents.Count);

            // 最高告警的 Codex 主席位排第一（warn 70%），且只有 1 条周额度轨道 + Credits 1,500（1499.5 取整）
            var codexCard = overview.ActiveAgents[0];
            Assert.Equal("codex", codexCard.SeatId);
            Assert.Equal("PROLITE", codexCard.PlanBadge);
            Assert.NotNull(codexCard.CreditsBadge);
            var singleWin = Assert.Single(codexCard.Windows);
            Assert.Equal("周额度", singleWin.Label);
            Assert.Equal(70, singleWin.UsedPercent);
            Assert.Equal("warn", singleWin.Tone);

            // 多开实例 work1 拥有双窗口，且已过期的 5h 窗口应自动归零为 0%
            var workCard = Assert.Single(overview.ActiveAgents, a => a.SeatId == "codex:inst:work1");
            Assert.Equal(2, workCard.Windows.Count);
            Assert.Equal("5h 窗口", workCard.Windows[0].Label);
            Assert.Equal(0, workCard.Windows[0].UsedPercent);
            Assert.Equal("新周期已重置", workCard.Windows[0].SubDisplay);
            Assert.Equal("周额度", workCard.Windows[1].Label);
            Assert.Equal(12, workCard.Windows[1].UsedPercent);
        }
        finally
        {
            if (File.Exists(tmp)) File.Delete(tmp);
        }
    }

    [Fact]
    public void QuotaHonestLocalStats_ShouldNotFakeWeeklyResetWithoutAnchor_AndRespectConfiguredAnchor()
    {
        var pricing = new ModelPricingCatalog();
        var usageSvc = new UsageStatsService(new SessionLogScanner(), pricing);
        var now = new DateTimeOffset(2026, 11, 28, 15, 45, 0, TimeSpan.FromHours(8)); // Saturday 15:45

        var entries = new List<UsageLogEntry>
        {
            // 7 天前 16:00 的历史会话（旧逻辑曾误算为 15m 后重置）
            new() { Id = "e1", Timestamp = now.AddDays(-7).AddMinutes(15), AppName = "Antigravity", Model = "gemini-4-hydrogen-high", EffectiveInputTokens = 10_000_000, CostUsd = 12.0, IsPriced = true },
            new() { Id = "e2", Timestamp = now.AddHours(-2), AppName = "Antigravity", Model = "gemini-4-hydrogen-high", EffectiveInputTokens = 5_000_000, CostUsd = 4.5, IsPriced = true }
        };

        // 1) 未设置周重置锚点且未设上限：周窗口应标为「近 7 日累计」且 ResetsAt == null，UsedPercent == null
        var docNoAnchor = new HubStateDocument
        {
            Seats = [new AppSeat { Id = "agy", Name = "Antigravity", LocalPort = 17893, Enabled = true }],
            QuotaSettings = new QuotaBudgetSettings
            {
                SeatRules = new Dictionary<string, SeatQuotaRule>(StringComparer.OrdinalIgnoreCase)
                {
                    ["agy"] = new SeatQuotaRule
                    {
                        BillingMode = "subscription_windows",
                        PrimaryWindowMinutes = 300,
                        SecondaryWindowMinutes = 10080
                    }
                }
            }
        };

        var ov1 = usageSvc.BuildQuotaOverview(docNoAnchor, [], nowOverride: now, entriesOverride: entries, rateLimitsOverride: new Dictionary<string, CodexRateLimitSnapshot>());
        var card1 = Assert.Single(ov1.ActiveAgents, a => a.SeatId == "agy");
        Assert.Equal("local_estimate", card1.SourceKind);
        Assert.False(card1.ShowCostMode);
        Assert.Equal(2, card1.Windows.Count);
        Assert.Null(card1.Windows[0].UsedPercent);
        Assert.Contains("Tokens", card1.Windows[0].UsedDisplay);
        Assert.DoesNotContain("$", card1.Windows[0].UsedDisplay);
        Assert.Contains("估 ", card1.Windows[0].SubDisplay);
        Assert.Equal("近 7 日累计", card1.Windows[1].Label);
        Assert.Null(card1.Windows[1].ResetsAt);
        Assert.Contains("2 次调用", card1.Windows[1].SubDisplay);

        // 2) 配置周重置锚点（每周四 12:00）：精确计算下一次周四 12:00 重置
        docNoAnchor.QuotaSettings.SeatRules["agy"].WeeklyResetDayOfWeek = (int)DayOfWeek.Thursday;
        docNoAnchor.QuotaSettings.SeatRules["agy"].WeeklyResetHour = 12;

        var ov2 = usageSvc.BuildQuotaOverview(docNoAnchor, [], nowOverride: now, entriesOverride: entries, rateLimitsOverride: new Dictionary<string, CodexRateLimitSnapshot>());
        var card2 = Assert.Single(ov2.ActiveAgents, a => a.SeatId == "agy");
        Assert.Equal("周额度", card2.Windows[1].Label);
        Assert.NotNull(card2.Windows[1].ResetsAt);
        Assert.Equal(DayOfWeek.Thursday, card2.Windows[1].ResetsAt!.Value.DayOfWeek);
        Assert.Equal(12, card2.Windows[1].ResetsAt!.Value.Hour);
        Assert.Contains("4d 20h 后重置", card2.Windows[1].SubDisplay);

        // 3) 跨时区防回归：传入 UTC+0 与 UTC-5 的周六 15:45，结果不得受宿主机本地时区影响
        foreach (var offset in new[] { TimeSpan.Zero, TimeSpan.FromHours(-5) })
        {
            var tzNow = new DateTimeOffset(2026, 11, 28, 15, 45, 0, offset);
            var tzEntries = new List<UsageLogEntry>
            {
                new() { Id = "tz-e1", Timestamp = tzNow.AddHours(-2), AppName = "Antigravity", Model = "gemini-4-hydrogen-high", EffectiveInputTokens = 5_000_000, CostUsd = 4.5, IsPriced = true }
            };
            var ovTz = usageSvc.BuildQuotaOverview(docNoAnchor, [], nowOverride: tzNow, entriesOverride: tzEntries, rateLimitsOverride: new Dictionary<string, CodexRateLimitSnapshot>());
            var cardTz = Assert.Single(ovTz.ActiveAgents, a => a.SeatId == "agy");
            Assert.Equal(offset, cardTz.Windows[1].ResetsAt!.Value.Offset);
            Assert.Equal(12, cardTz.Windows[1].ResetsAt!.Value.Hour);
            Assert.Contains("4d 20h 后重置", cardTz.Windows[1].SubDisplay);
        }
    }

    [Fact]
    public void ExternalQuotaProvider_ShouldParseAgusageAndStandardJson_AndOverrideLocalEstimate()
    {
        var now = new DateTimeOffset(2026, 11, 28, 15, 45, 0, TimeSpan.FromHours(8));
        string agusageJson = """
        {
          "plan": "PRO",
          "models": [
            { "label": "5h 窗口", "remainingFraction": 0.34, "windowMinutes": 300, "resetTime": "2026-11-28T18:06:00+08:00" },
            { "label": "周额度", "remainingFraction": 0.34, "windowMinutes": 10080, "resetTime": "2026-12-04T11:45:00+08:00" }
          ]
        }
        """;

        var parsed = ExternalQuotaProviderService.ParseExternalQuotaJson(agusageJson, "agy", now);
        Assert.NotNull(parsed);
        Assert.Equal("external_cli", parsed!.SourceKind);
        Assert.Equal("PRO", parsed.PlanBadge);
        Assert.Equal(2, parsed.Windows.Count);
        Assert.All(parsed.Windows, w =>
        {
            Assert.Equal(66.0, w.UsedPercent);
            Assert.True(w.IsNativeServerPercent);
            Assert.Contains("剩 34%", w.UsedDisplay);
        });

        // 注入 BuildQuotaOverview 后应优先覆盖本地估算
        var usageSvc = new UsageStatsService(new SessionLogScanner(), new ModelPricingCatalog());
        var doc = new HubStateDocument
        {
            Seats = [new AppSeat { Id = "agy", Name = "Antigravity", LocalPort = 17893, Enabled = true }]
        };
        var liveMap = new Dictionary<string, LiveQuotaSnapshot>(StringComparer.OrdinalIgnoreCase) { ["agy"] = parsed };
        var ov = usageSvc.BuildQuotaOverview(doc, [], nowOverride: now, entriesOverride: [], rateLimitsOverride: new Dictionary<string, CodexRateLimitSnapshot>(), liveQuotas: liveMap);
        var card = Assert.Single(ov.ActiveAgents, a => a.SeatId == "agy");
        Assert.Equal("external_cli", card.SourceKind);
        Assert.Equal("PRO", card.PlanBadge);
        Assert.Equal(66.0, card.MaxUsedPercent);

        // 命令行引号拆解验证
        var (exe, args) = ExternalQuotaProviderService.SplitCommandLine("\"C:\\Program Files\\agusage\\agusage.exe\" --json --pool gemini");
        Assert.Equal("C:\\Program Files\\agusage\\agusage.exe", exe);
        Assert.Equal(["--json", "--pool", "gemini"], args);
    }

    [Fact]
    public void ClaudeOAuthQuotaClient_ShouldParseFiveHourAndWeeklyUtilization_AndZeroExpiredWindow()
    {
        var now = new DateTimeOffset(2026, 11, 28, 15, 45, 0, TimeSpan.FromHours(8));
        string oauthJson = """
        {
          "five_hour": { "utilization": 72.5, "resets_at": "2026-11-28T14:00:00+08:00" },
          "seven_day": { "utilization": 41.0, "resets_at": "2026-12-03T08:00:00+08:00" }
        }
        """;

        var parsed = ClaudeOAuthQuotaClient.ParseClaudeOAuthUsageJson(oauthJson, now);
        Assert.NotNull(parsed);
        Assert.Equal("oauth_api", parsed!.SourceKind);
        Assert.Equal(2, parsed.Windows.Count);

        // five_hour 已过期应自动归零
        Assert.Equal("5h 会话块", parsed.Windows[0].Label);
        Assert.Equal(0, parsed.Windows[0].UsedPercent);
        Assert.Equal("新周期已重置", parsed.Windows[0].SubDisplay);

        // seven_day 保留精确利用率与剩余比例
        Assert.Equal("周额度", parsed.Windows[1].Label);
        Assert.Equal(41.0, parsed.Windows[1].UsedPercent);
        Assert.Contains("剩 59%", parsed.Windows[1].UsedDisplay);
    }

    [Fact]
    public void NodePurityAnalyzer_ShouldScoreResidentialDualIspHigh_AndPenalizeDatacenterMultiSourceAndCfChallenge()
    {
        var now = new DateTimeOffset(2026, 11, 28, 22, 0, 0, TimeSpan.FromHours(8));

        // 1. 原生双 ISP 住宅节点 + 住宅 PTR + 3 个 AI 平台全通 -> S 级高分
        var cleanReport = NodePurityAnalyzer.ComputePurityReport(new PurityRawSignals
        {
            ExitIp = "82.24.73.13",
            Asn = "AS7922",
            AsnOrg = "Comcast Cable Communications, LLC",
            AsnTypeRaw = "isp",
            CompanyTypeRaw = "isp",
            CountryCode = "US",
            AsnCountryCode = "US",
            ExitTimezone = "America/Los_Angeles",
            PtrRecord = "c-82-24-73-13.hsd1.ca.comcast.net",
            AiReachability = ["Claude 320ms", "ChatGPT 290ms", "AGY 310ms"]
        }, now);

        Assert.True(cleanReport.Score >= 85, $"Expected S-grade >= 85, actual {cleanReport.Score}");
        Assert.Equal("S", cleanReport.Grade);
        Assert.True(cleanReport.IsDualIsp);
        Assert.Equal("residential", cleanReport.PtrCategory);
        Assert.False(cleanReport.IsBroadcastIp);
        Assert.False(cleanReport.MultiSourceAmplified);
        Assert.Equal(5, cleanReport.Dimensions.Count);

        // 2. 机房托管 + 代理标记 + IPQS 78 多源联动放大 + 广播 IP + 允许跳过证书 -> C 级高危
        var riskyReport = NodePurityAnalyzer.ComputePurityReport(new PurityRawSignals
        {
            ExitIp = "103.219.195.228",
            Asn = "AS14061",
            AsnOrg = "DigitalOcean, LLC",
            AsnTypeRaw = "hosting",
            CompanyTypeRaw = "hosting",
            CountryCode = "JP",
            AsnCountryCode = "US",
            ExitTimezone = "Asia/Tokyo",
            PtrRecord = "vps-103-219.digitalocean.com",
            IsDatacenter = true,
            IsProxy = true,
            IsAbuser = true,
            AbuserScoreRatio = 0.08,
            IpqsFraudScore = 78,
            AllowInsecure = true,
            AiReachability = ["Claude ✕", "ChatGPT ✕", "AGY ✕"]
        }, now);

        Assert.Equal("C", riskyReport.Grade);
        Assert.True(riskyReport.Score < 40, $"Expected C-grade < 40, actual {riskyReport.Score}");
        Assert.True(riskyReport.MultiSourceAmplified);
        Assert.True(riskyReport.IsBroadcastIp);
        Assert.NotEmpty(riskyReport.RiskFlags);
        Assert.NotEmpty(riskyReport.Recommendations);

        // 3. 即使 ASN 为住宅，只要触发 Cloudflare 挑战或 Tor 节点，总分必须封顶 <= 38 (C 级)
        var cfChallenged = NodePurityAnalyzer.ComputePurityReport(new PurityRawSignals
        {
            ExitIp = "82.24.73.14",
            Asn = "AS7922",
            AsnOrg = "Comcast Cable",
            AsnTypeRaw = "isp",
            CompanyTypeRaw = "isp",
            CountryCode = "US",
            AsnCountryCode = "US",
            PtrRecord = "c-82-24-73-14.hsd1.ca.comcast.net",
            CloudflareChallenged = true,
            AiReachability = ["Claude 403/1020", "ChatGPT 300ms"]
        }, now);

        Assert.True(cfChallenged.CloudflareChallenged);
        Assert.True(cfChallenged.Score <= 38, $"CF challenge must cap score <= 38, actual {cfChallenged.Score}");
        Assert.Equal("C", cfChallenged.Grade);
    }

    [Fact]
    public void NodePurityAnalyzer_EvaluateSeatRisks_ShouldDetectSharedExitIpAndRecommendCleanNode()
    {
        var cleanNode = new ProxyNode
        {
            Id = "node-clean",
            Name = "US 静态双ISP住宅",
            Protocol = ProxyProtocol.SOCKS5,
            Status = "online",
            LatencyMs = 240,
            ExitIp = "82.24.73.13",
            Purity = new NodePurityReport
            {
                Score = 94,
                Grade = "S",
                GradeLabel = "原生纯净",
                AsnType = "isp",
                ExitTimezone = "America/Los_Angeles"
            }
        };
        var dirtyNode = new ProxyNode
        {
            Id = "node-dirty",
            Name = "HK 共享机房节点",
            Protocol = ProxyProtocol.SHADOWSOCKS,
            Status = "online",
            LatencyMs = 120,
            ExitIp = "103.219.195.228",
            Purity = new NodePurityReport
            {
                Score = 28,
                Grade = "C",
                GradeLabel = "高危污染",
                AsnType = "hosting",
                CloudflareChallenged = true,
                ExitTimezone = "Asia/Hong_Kong"
            }
        };

        var seats = new List<AppSeat>
        {
            new() { Id = "claude", Name = "Claude", Enabled = true, BoundNodeId = "node-dirty", LocalPort = 17891 },
            new() { Id = "codex", Name = "Codex CLI", Enabled = true, BoundNodeId = "node-dirty", LocalPort = 17895 }
        };

        var alerts = NodePurityAnalyzer.EvaluateSeatRisks(seats, [], [cleanNode, dirtyNode], TimeZoneInfo.Utc);
        var claudeAlert = Assert.Single(alerts, a => a.SeatId == "claude");
        Assert.Equal("critical", claudeAlert.Level);
        Assert.Contains("Codex CLI", claudeAlert.SharedExitIpSeats);
        Assert.Equal("node-clean", claudeAlert.RecommendedNodeId);
        Assert.Equal(94, claudeAlert.RecommendedNodeScore);
        Assert.NotEmpty(claudeAlert.Reasons);
    }

    [Fact]
    public void IsolationSettings_ToRedactedCopy_AndVaultEncryption_ShouldProtectIpqsApiKey()
    {
        var iso = new IsolationSettings
        {
            InjectWebRtcGuard = true,
            AlignExitTimezoneOnLaunch = true,
            IpqsApiKey = "ipqs_secret_test_key_999"
        };

        var redacted = iso.ToRedactedCopy();
        Assert.Null(redacted.IpqsApiKey);
        Assert.True(redacted.HasIpqsApiKey);
        Assert.True(redacted.InjectWebRtcGuard);
        Assert.True(redacted.AlignExitTimezoneOnLaunch);

        // 验证 CredentialVault 加密/解密往返与密文前缀
        string tempDir = Path.Combine(Path.GetTempPath(), $"aph-vault-test-{Guid.NewGuid():N}");
        try
        {
            var vault = new CredentialVault(tempDir);
            string? encrypted = vault.Protect(iso.IpqsApiKey);
            Assert.True(CredentialVault.IsEncrypted(encrypted));
            Assert.NotEqual(iso.IpqsApiKey, encrypted);
            Assert.Equal("ipqs_secret_test_key_999", vault.Unprotect(encrypted));
        }
        finally
        {
            try { Directory.Delete(tempDir, true); } catch { }
        }
    }

    [Fact]
    public void NodePurityAnalyzer_CrossVoting_ShouldVetoPeeringDbSpoofing_ClassifyNspAsBusiness_AndCapLowConfidence()
    {
        var now = new DateTimeOffset(2026, 11, 28, 23, 30, 0, TimeSpan.FromHours(8));

        // 1. 反造假测试：BAGE CLOUD LLC 在 PeeringDB 自申报 Cable/DSL/ISP，但 proxycheck 标为 VPN/proxy=yes 且组织名含 CLOUD -> 必须一票否决为 hosting 且高危
        var spoofed = NodePurityAnalyzer.ComputePurityReport(new PurityRawSignals
        {
            ExitIp = "103.219.195.228",
            Asn = "AS63150",
            AsnOrg = "Bage Cloud LLC",
            CountryCode = "HK",
            ProxyCheckType = "VPN",
            ProxyCheckRisk = 66,
            IsProxy = true,
            IsVpn = true,
            PeeringDbType = "Cable/DSL/ISP",
            DataSources = ["proxycheck.io", "PeeringDB"],
            AiReachability = ["Claude 200ms", "ChatGPT 200ms", "AGY 200ms"]
        }, now);

        Assert.Equal("hosting", spoofed.AsnType);
        Assert.Equal("high", spoofed.Confidence);
        Assert.True(spoofed.MultiSourceAmplified);
        Assert.True(spoofed.Score < 50, $"Spoofed VPN cloud must not score high, actual {spoofed.Score}");

        // 2. Tier-1 骨干网 NSP（如 Level 3 / Lumen）归为 business，绝不误判为住宅 ISP
        var nsp = NodePurityAnalyzer.ComputePurityReport(new PurityRawSignals
        {
            ExitIp = "82.24.73.13",
            Asn = "AS3356",
            AsnOrg = "Level 3 Communications, Inc.",
            CountryCode = "JP",
            AsnCountryCode = "GB",
            ProxyCheckType = "Business",
            ProxyCheckRisk = 0,
            PeeringDbType = "NSP",
            DataSources = ["proxycheck.io", "PeeringDB", "RIPEstat"],
            AiReachability = ["Claude 300ms", "ChatGPT 300ms", "AGY 300ms"]
        }, now);

        Assert.Equal("business", nsp.AsnType);
        Assert.True(nsp.IsBroadcastIp);
        Assert.Equal("high", nsp.Confidence);

        // 3. 情报源全部受限时（无 ASN / 无分类），Confidence == "low" 且总分保守封顶 <= 58（绝不虚高评为 A 71）
        var lowConf = NodePurityAnalyzer.ComputePurityReport(new PurityRawSignals
        {
            ExitIp = "198.51.100.10",
            AiReachability = ["Claude 150ms", "ChatGPT 150ms", "AGY 150ms"]
        }, now);

        Assert.Equal("unknown", lowConf.AsnType);
        Assert.Equal("low", lowConf.Confidence);
        Assert.True(lowConf.Score <= 58, $"Low confidence report must be capped <= 58, actual {lowConf.Score}");
        Assert.Equal("B", lowConf.Grade);
        Assert.Equal("情报不足", lowConf.GradeLabel);
    }

    [Fact]
    public void AppUpdateService_ShouldParseReleaseAssets_VerifyTrustedUrls_AndParseSha256Sums()
    {
        string releaseJson = """
        {
          "tag_name": "v0.9.0",
          "html_url": "https://github.com/HeyoCode/Agent_Proxy_Hub/releases/tag/v0.9.0",
          "published_at": "2026-11-29T00:00:00Z",
          "body": "### 新增\n- 一键升级功能",
          "assets": [
            {
              "name": "AgentProxyHub-Setup-v0.9.0-win-x64-standalone.exe",
              "browser_download_url": "https://github.com/HeyoCode/Agent_Proxy_Hub/releases/download/v0.9.0/AgentProxyHub-Setup-v0.9.0-win-x64-standalone.exe",
              "size": 78000000
            },
            {
              "name": "AgentProxyHub-Setup-v0.9.0-win-x64.exe",
              "browser_download_url": "https://github.com/HeyoCode/Agent_Proxy_Hub/releases/download/v0.9.0/AgentProxyHub-Setup-v0.9.0-win-x64.exe",
              "size": 3040000
            },
            {
              "name": "AgentProxyHub-v0.9.0-macos-arm64.dmg",
              "browser_download_url": "https://github.com/HeyoCode/Agent_Proxy_Hub/releases/download/v0.9.0/AgentProxyHub-v0.9.0-macos-arm64.dmg",
              "size": 12000000
            },
            {
              "name": "SHA256SUMS.txt",
              "browser_download_url": "https://github.com/HeyoCode/Agent_Proxy_Hub/releases/download/v0.9.0/SHA256SUMS.txt",
              "size": 128
            }
          ]
        }
        """;

        // Windows 应优先选择轻量安装包而非 standalone
        var winRep = AppUpdateService.ParseReleaseJson(releaseJson, "0.8.2", isWindows: true, isMac: false);
        Assert.True(winRep.Ok);
        Assert.True(winRep.HasUpdate);
        Assert.Equal("0.9.0", winRep.LatestVersion);
        Assert.Equal("AgentProxyHub-Setup-v0.9.0-win-x64.exe", winRep.AssetName);
        Assert.True(winRep.CanOneClickUpgrade);
        Assert.NotNull(winRep.Sha256SumsUrl);

        // macOS 应选择 .dmg
        var macRep = AppUpdateService.ParseReleaseJson(releaseJson, "0.8.2", isWindows: false, isMac: true);
        Assert.Equal("AgentProxyHub-v0.9.0-macos-arm64.dmg", macRep.AssetName);
        Assert.True(macRep.CanOneClickUpgrade);

        // 下载域名白名单校验（放行官方仓库与 GitHub Assets，拦截恶意域名/非 HTTPS）
        Assert.True(AppUpdateService.IsTrustedGitHubDownloadUrl(winRep.DownloadUrl));
        Assert.True(AppUpdateService.IsTrustedGitHubDownloadUrl("https://objects.githubusercontent.com/github-production-release-asset/123"));
        Assert.False(AppUpdateService.IsTrustedGitHubDownloadUrl("https://evil.example.com/AgentProxyHub-Setup.exe"));
        Assert.False(AppUpdateService.IsTrustedGitHubDownloadUrl("http://github.com/HeyoCode/Agent_Proxy_Hub/releases/download/v0.9.0/a.exe"));

        // SHA256SUMS.txt 精确匹配
        string sums = "cfba94effae3122ca96039f4e47a9c7b186374ed35d45f76ba3db962d5472239  AgentProxyHub-Setup-v0.9.0-win-x64.exe\n";
        Assert.Equal("cfba94effae3122ca96039f4e47a9c7b186374ed35d45f76ba3db962d5472239",
            AppUpdateService.ParseExpectedSha256(sums, "AgentProxyHub-Setup-v0.9.0-win-x64.exe"));
        Assert.Null(AppUpdateService.ParseExpectedSha256(sums, "other.exe"));
    }

    [Fact]
    public void Wave1_ResetSince_ShouldFilterCumulativeUsage_WhilePreservingRealContextTokens()
    {
        var now = new DateTimeOffset(2026, 11, 29, 2, 0, 0, TimeSpan.FromHours(8));
        var resetAt = now.AddMinutes(-30);
        var entries = new List<UsageLogEntry>
        {
            new() { Id = "old-1", Timestamp = now.AddHours(-1), AppName = "Antigravity", Model = "gemini-4", EffectiveInputTokens = 10000, CacheReadTokens = 190000, OutputTokens = 2000, ConversationId = "agy:c1" },
            new() { Id = "new-1", Timestamp = now.AddMinutes(-10), AppName = "Antigravity", Model = "gemini-4", EffectiveInputTokens = 15000, CacheReadTokens = 300000, OutputTokens = 3000, ConversationId = "agy:c1" }
        };

        var doc = new HubStateDocument
        {
            Seats = [new AppSeat { Id = "agy", Name = "Antigravity", LocalPort = 17893, Enabled = true }],
            QuotaSettings = new QuotaBudgetSettings
            {
                SeatRules = new(StringComparer.OrdinalIgnoreCase)
                {
                    ["agy"] = new SeatQuotaRule { ResetSince = resetAt }
                }
            }
        };

        var usageSvc = new UsageStatsService(new SessionLogScanner(Path.Combine(Path.GetTempPath(), $"aph-empty-{Guid.NewGuid():N}")), new ModelPricingCatalog());
        var ov = usageSvc.BuildQuotaOverview(doc, [], nowOverride: now, entriesOverride: entries, rateLimitsOverride: new Dictionary<string, CodexRateLimitSnapshot>());
        var card = Assert.Single(ov.ActiveAgents, a => a.SeatId == "agy");

        // 仅统计 ResetSince 之后的 1 条新调用，但保留原对话真实上下文 315K
        Assert.Equal(1, card.TodayRequests);
        Assert.Equal(318_000, card.TodayTokens);
        Assert.Equal(315_000, card.LatestContextTokens);
        Assert.Equal(resetAt, card.ResetSince);
    }

    [Fact]
    public void Wave2_AntigravityProtobufDecoder_ShouldEnforceZeroDoubleCountingInvariant()
    {
        // 手工构造二进制 Protobuf Usage 消息：
        // f2(input)=1000, f3(combined_out)=600, f4(cache_write)=200, f5(cache_read)=5000, f9(thinking)=400 (无 f10 -> output 应为 600-400=200，绝不双计)
        static void WriteVarint(List<byte> buf, ulong v)
        {
            while (v >= 0x80) { buf.Add((byte)((v & 0x7F) | 0x80)); v >>= 7; }
            buf.Add((byte)v);
        }
        static void WriteField(List<byte> buf, uint fn, ulong val)
        {
            WriteVarint(buf, (fn << 3) | 0);
            WriteVarint(buf, val);
        }

        var bytes = new List<byte>();
        WriteField(bytes, 2, 1000);
        WriteField(bytes, 3, 600);
        WriteField(bytes, 4, 200);
        WriteField(bytes, 5, 5000);
        WriteField(bytes, 9, 400);

        var usage = AntigravityNativeTelemetryReader.DecodeUsageProto(bytes.ToArray());
        Assert.NotNull(usage);
        Assert.Equal(1000, usage!.InputTokens);
        Assert.Equal(200, usage.OutputTokens);
        Assert.Equal(400, usage.ThinkingTokens);
        Assert.Equal(5000, usage.CacheReadTokens);
        Assert.Equal(200, usage.CacheWriteTokens);
        Assert.Equal(6800, usage.TotalTokens);
    }

    [Fact]
    public void Wave3_MultiPlatformQuotaParsers_AndManagedInstanceBoundary_ShouldWorkSafely()
    {
        var now = new DateTimeOffset(2026, 11, 29, 2, 0, 0, TimeSpan.FromHours(8));

        // 1. Copilot 配额 JSON 解析
        string copilotJson = """
        {
          "copilot_plan": "pro",
          "quota_reset_date_utc": "2026-12-05T00:00:00Z",
          "quota_snapshots": {
            "premium_interactions": { "percent_remaining": 32.5, "unlimited": false },
            "completions": { "unlimited": true }
          }
        }
        """;
        var copilot = MultiPlatformQuotaClient.ParseCopilotQuotaJson(copilotJson, now);
        Assert.NotNull(copilot);
        Assert.Equal("PRO", copilot!.PlanBadge);
        Assert.Equal(2, copilot.Windows.Count);
        Assert.Equal(67.5, copilot.Windows[0].UsedPercent);
        Assert.Equal("warn", copilot.Windows[0].Tone);

        // 2. Cursor 配额 JSON 解析
        string cursorJson = """
        {
          "gpt-4": { "numRequests": 450, "maxRequestUsage": 500 }
        }
        """;
        var cursor = MultiPlatformQuotaClient.ParseCursorUsageJson(cursorJson, now);
        Assert.NotNull(cursor);
        Assert.Single(cursor!.Windows);
        Assert.Equal(90.0, cursor.Windows[0].UsedPercent);
        Assert.Equal("critical", cursor.Windows[0].Tone);

        // 3. 多开实例受管目录边界保护（仅允许受管根目录子路径，拒绝外部目录与目录穿越）
        string managedRoot = Path.Combine(Path.GetTempPath(), $"aph-managed-{Guid.NewGuid():N}", "instances");
        string safeChild = Path.Combine(managedRoot, "cursor-work");
        string traversal = Path.Combine(managedRoot, "..", "outside");
        string externalDir = Path.Combine(Path.GetTempPath(), "unrelated-user-folder");

        Assert.True(AppInstanceManager.IsInsideManagedInstancesRoot(safeChild, managedRoot));
        Assert.False(AppInstanceManager.IsInsideManagedInstancesRoot(traversal, managedRoot));
        Assert.False(AppInstanceManager.IsInsideManagedInstancesRoot(externalDir, managedRoot));
    }

    [Fact]
    public void AppProxyTakeoverService_WindowsInteractiveShellShouldUseEncodedCommandWithoutSemicolons()
    {
        string script =
            "$env:HTTP_PROXY='http://127.0.0.1:17892'; $env:HTTPS_PROXY='http://127.0.0.1:17892'\n" +
            "Write-Host '直接输入 codex 即可从专属出口通道通信，不影响系统或 Clash。' -ForegroundColor DarkGray";

        var wtPsi = AppProxyTakeoverService.BuildWindowsInteractiveShellStartInfo(
            script,
            @"C:\Program Files\PowerShell\7\pwsh.exe",
            @"C:\Users\demo\AppData\Local\Microsoft\WindowsApps\wt.exe");

        Assert.Equal(@"C:\Users\demo\AppData\Local\Microsoft\WindowsApps\wt.exe", wtPsi.FileName);
        Assert.True(wtPsi.UseShellExecute);
        Assert.Contains("-EncodedCommand", wtPsi.ArgumentList);
        Assert.DoesNotContain("-Command", wtPsi.ArgumentList);
        // 关键防回归：wt.exe 参数中绝不能出现分号 ';'，否则 Windows Terminal 会将其拆分为多标签并触发 0x80070002
        Assert.All(wtPsi.ArgumentList, arg => Assert.DoesNotContain(';', arg));

        int idx = wtPsi.ArgumentList.IndexOf("-EncodedCommand");
        string decoded = Encoding.Unicode.GetString(Convert.FromBase64String(wtPsi.ArgumentList[idx + 1]));
        Assert.Equal(script, decoded);

        var directPsi = AppProxyTakeoverService.BuildWindowsInteractiveShellStartInfo(
            script,
            "powershell.exe",
            wtAliasPath: null);
        Assert.Equal("powershell.exe", directPsi.FileName);
        Assert.Contains("-EncodedCommand", directPsi.ArgumentList);
        Assert.All(directPsi.ArgumentList, arg => Assert.DoesNotContain(';', arg));
    }

    [Fact]
    public void AppUpdateService_WindowsUpgradeShouldLaunchInstallerDirectlyWithoutCmdWrapper()
    {
        string installer = @"C:\Users\demo\.agent-proxy-hub\updates\AgentProxyHub-Setup-v0.8.6-win-x64.exe";
        var psi = AppUpdateService.BuildWindowsUpgradeInstallerStartInfo(installer);

        Assert.Equal(installer, psi.FileName);
        Assert.True(psi.UseShellExecute);
        Assert.DoesNotContain("cmd.exe", psi.FileName, StringComparison.OrdinalIgnoreCase);
        Assert.Contains("/SILENT", psi.Arguments, StringComparison.OrdinalIgnoreCase);
        Assert.Contains("/RELAUNCH=1", psi.Arguments, StringComparison.OrdinalIgnoreCase);
    }

    [Fact]
    public void ChatGptDesktop_ShouldResolveMsixAlias_AndGenerateChromiumProxyTakeoverLauncher()
    {
        string tempRoot = Path.Combine(Path.GetTempPath(), $"aph_gpt_desktop_{Guid.NewGuid():N}");
        string appDataLocal = Path.Combine(tempRoot, "Local");
        string programFiles = Path.Combine(tempRoot, "ProgramFiles");
        string roaming = Path.Combine(tempRoot, "Roaming");
        Directory.CreateDirectory(appDataLocal);
        Directory.CreateDirectory(programFiles);
        Directory.CreateDirectory(roaming);

        try
        {
            // 1) 回退扫描 WindowsApps\OpenAI.Codex_*\app\ChatGPT.exe
            string msixExe = Path.Combine(programFiles, "WindowsApps", "OpenAI.Codex_26.1120.0_x64__abc", "app", "ChatGPT.exe");
            Directory.CreateDirectory(Path.GetDirectoryName(msixExe)!);
            File.WriteAllText(msixExe, "stub");
            Assert.Equal(msixExe, AppProxyTakeoverService.ResolveChatGptDesktopExecutable(appDataLocal, programFiles));

            // 2) 存在官方 AppExecutionAlias (chatgpt-desktop.exe) 时优先选用别名
            string aliasExe = Path.Combine(appDataLocal, "Microsoft", "WindowsApps", "chatgpt-desktop.exe");
            Directory.CreateDirectory(Path.GetDirectoryName(aliasExe)!);
            File.WriteAllText(aliasExe, "stub");
            Assert.Equal(aliasExe, AppProxyTakeoverService.ResolveChatGptDesktopExecutable(appDataLocal, programFiles));

            // 3) 独立席位一键接管生成带 --proxy-server 与 WebRTC 防泄露参数的启动脚本，且支持无损还原
            var svc = new AppProxyTakeoverService(tempRoot, roaming, appDataLocal, _ => false, forceMacOs: false);
            var seat = new AppSeat
            {
                Id = "chatgpt-desktop",
                Name = "ChatGPT Desktop",
                LocalPort = 17912,
                Enabled = true
            };

            var (okOn, _, stOn) = svc.SetTakeover(seat, true);
            Assert.True(okOn);
            Assert.True(stOn.IsTakenOver);
            Assert.Contains("MSIX", stOn.ModeSummary, StringComparison.OrdinalIgnoreCase);
            Assert.True(File.Exists(stOn.TargetPath));
            string script = File.ReadAllText(stOn.TargetPath!);
            Assert.Contains("--proxy-server=http://127.0.0.1:17912", script);
            Assert.Contains("--force-webrtc-ip-handling-policy=disable_non_proxied_udp", script);
            Assert.Contains("chatgpt-desktop.exe", script);

            var (okOff, _, stOff) = svc.SetTakeover(seat, false);
            Assert.True(okOff);
            Assert.False(stOff.IsTakenOver);
        }
        finally
        {
            if (Directory.Exists(tempRoot)) Directory.Delete(tempRoot, true);
        }
    }

    [Fact]
    public void UsageStatsService_OrderSeats_ShouldDefaultToFrequencyAndRespectManualOrderAndPinned()
    {
        var usageSvc = new UsageStatsService(new SessionLogScanner(), new ModelPricingCatalog());
        var now = new DateTimeOffset(2026, 11, 29, 22, 0, 0, TimeSpan.FromHours(8));

        var seats = new List<AppSeat>
        {
            new() { Id = "claude", Name = "Claude", LocalPort = 17891, Enabled = false, SortOrder = 1 },
            new() { Id = "chatgpt", Name = "ChatGPT", LocalPort = 17892, Enabled = true, SortOrder = 2 },
            new() { Id = "agy", Name = "Antigravity", LocalPort = 17893, Enabled = true, SortOrder = 3 },
            new() { Id = "chatgpt-desktop", Name = "ChatGPT Desktop", LocalPort = 17912, Enabled = true, SortOrder = 4 },
            new() { Id = "cursor", Name = "Cursor", LocalPort = 17894, Enabled = false, SortOrder = 5, IsPinned = true }
        };

        var entries = new List<UsageLogEntry>
        {
            // Antigravity 今日高频 4 次调用
            new() { Id = "a1", Timestamp = now.AddHours(-1), AppName = "Antigravity", Model = "gemini-4-neon", EffectiveInputTokens = 1000 },
            new() { Id = "a2", Timestamp = now.AddHours(-2), AppName = "Antigravity", Model = "gemini-4-neon", EffectiveInputTokens = 1000 },
            new() { Id = "a3", Timestamp = now.AddHours(-3), AppName = "Antigravity", Model = "gemini-4-neon", EffectiveInputTokens = 1000 },
            new() { Id = "a4", Timestamp = now.AddHours(-4), AppName = "Antigravity", Model = "gemini-4-neon", EffectiveInputTokens = 1000 },
            // Codex CLI (chatgpt 席位) 今日 1 次调用
            new() { Id = "c1", Timestamp = now.AddHours(-1), AppName = "Codex", Model = "gpt-5", EffectiveInputTokens = 1000 }
        };

        // ChatGPT Desktop 无本地日志，但有 10 条本地独立端口穿透连接与真实流量
        var traffic = new List<SeatTrafficSnapshot>
        {
            new() { SeatId = "chatgpt-desktop", TotalConnections = 10, BytesTx = 2048, BytesRx = 8192 },
            new() { SeatId = "agy", TotalConnections = 20, BytesTx = 4096, BytesRx = 16384 }
        };
        var takeovers = new List<SeatTakeoverStatus>
        {
            new() { SeatId = "agy", IsTakenOver = true, IsProcessRunning = true },
            new() { SeatId = "chatgpt-desktop", IsTakenOver = true, IsProcessRunning = true }
        };

        // 1) 默认按使用频率自动排序：置顶 cursor 第 1，其后 agy > chatgpt-desktop > chatgpt > claude
        var freqOrdered = usageSvc.OrderSeats(seats, "frequency", traffic, takeovers, nowOverride: now, entriesOverride: entries);
        Assert.Equal(["cursor", "agy", "chatgpt-desktop", "chatgpt", "claude"], freqOrdered.Select(s => s.Id).ToArray());

        // 2) 手动排序模式：置顶 cursor 第 1，其余严格按 SortOrder (1,2,3,4) 排列
        var manualOrdered = usageSvc.OrderSeats(seats, "manual", traffic, takeovers, nowOverride: now, entriesOverride: entries);
        Assert.Equal(["cursor", "claude", "chatgpt", "agy", "chatgpt-desktop"], manualOrdered.Select(s => s.Id).ToArray());

        // 3) 偏好持久化往返验证（默认 frequency，改 manual 后落盘保留）
        string tmpDir = Path.Combine(Path.GetTempPath(), $"aph_sortpref_{Guid.NewGuid():N}");
        Directory.CreateDirectory(tmpDir);
        try
        {
            var store = new HubStateStore(tmpDir);
            var doc = store.LoadOrCreateDefault();
            Assert.Equal("frequency", doc.Preferences.SeatSortMode);
            doc.Preferences.SeatSortMode = "manual";
            store.Save(doc);

            var reloaded = store.LoadOrCreateDefault();
            Assert.Equal("manual", reloaded.Preferences.SeatSortMode);
        }
        finally
        {
            if (Directory.Exists(tmpDir)) Directory.Delete(tmpDir, true);
        }
    }

    [Fact]
    public void QuotaOverview_DisabledUntakenOverSeatShouldNotShowGreenDotOrInflateActiveCount()
    {
        var usageSvc = new UsageStatsService(new SessionLogScanner(), new ModelPricingCatalog());
        var now = new DateTimeOffset(2026, 11, 30, 1, 20, 0, TimeSpan.FromHours(8));

        var doc = new HubStateDocument
        {
            Seats =
            [
                new AppSeat { Id = "agy", Name = "Antigravity", LocalPort = 17893, Enabled = true },
                new AppSeat { Id = "chatgpt-desktop", Name = "ChatGPT Desktop", LocalPort = 17912, Enabled = true },
                new AppSeat { Id = "chatgpt", Name = "ChatGPT", LocalPort = 17892, Enabled = false }
            ]
        };

        // 即使外部存在同名未接管进程，已暂停且取消接管的 chatgpt 席位不应亮绿灯或计入活跃席位数
        var takeovers = new List<SeatTakeoverStatus>
        {
            new() { SeatId = "agy", IsTakenOver = true, IsProcessRunning = true },
            new() { SeatId = "chatgpt-desktop", IsTakenOver = true, IsProcessRunning = true },
            new() { SeatId = "chatgpt", IsTakenOver = false, IsProcessRunning = true }
        };

        var ov = usageSvc.BuildQuotaOverview(
            doc,
            [],
            takeovers,
            nowOverride: now,
            entriesOverride: [],
            rateLimitsOverride: new Dictionary<string, CodexRateLimitSnapshot>());

        Assert.DoesNotContain(ov.ActiveAgents, a => a.SeatId == "chatgpt");
        Assert.Equal("配额稳态 · 2 席活跃", ov.HeadlineStatus);

        // 若已暂停席位存在近 7 日历史记录，应展示为非运行态（不亮绿灯）且不虚报「端口监听中」
        var histEntries = new List<UsageLogEntry>
        {
            new() { Id = "old-1", Timestamp = now.AddDays(-2), AppName = "Codex", Model = "gpt-5", EffectiveInputTokens = 1000 }
        };
        var ovWithHistory = usageSvc.BuildQuotaOverview(
            doc,
            [],
            takeovers,
            nowOverride: now,
            entriesOverride: histEntries,
            rateLimitsOverride: new Dictionary<string, CodexRateLimitSnapshot>());

        var chatgptCard = Assert.Single(ovWithHistory.ActiveAgents, a => a.SeatId == "chatgpt");
        Assert.False(chatgptCard.IsRunning);
        Assert.Equal("席位已暂停", chatgptCard.Windows[0].UsedDisplay);
        Assert.Equal("配额稳态 · 2 席活跃", ovWithHistory.HeadlineStatus);

        // 验证 ChatGPT Desktop MSIX 内置 codex.exe 不会被误判为独立 Codex CLI
        Assert.True(AppProxyTakeoverService.IsBundledDesktopCodexPath(
            @"C:\Program Files\WindowsApps\OpenAI.Codex_26.1120.6357.0_x64__2p2nqsd0c76g0\app\resources\codex.exe"));
        Assert.False(AppProxyTakeoverService.IsBundledDesktopCodexPath(
            @"C:\Users\demo\AppData\Roaming\npm\node_modules\@openai\codex\bin\codex.exe"));
    }

    [Fact]
    public void AuditFix_HubStateStore_PreservesPurity_EncryptsVlessUuid_AndBacksUpCorruptState()
    {
        string tmpDir = Path.Combine(Path.GetTempPath(), $"aph_store_audit_{Guid.NewGuid():N}");
        Directory.CreateDirectory(tmpDir);
        try
        {
            var store = new HubStateStore(tmpDir);
            var doc = store.LoadOrCreateDefault();
            doc.Nodes.Add(new ProxyNode
            {
                Id = "vless-1",
                Name = "US-Reality",
                Protocol = ProxyProtocol.VLESS,
                Host = "edge.example.com",
                Port = 443,
                Username = "11111111-2222-3333-4444-555555555555",
                Purity = new NodePurityReport { Score = 92, Grade = "S", GradeLabel = "原生纯净", Tone = "ok" }
            });
            store.Save(doc);

            // 磁盘 state.json 必须加密 VLESS UUID 且保留 Purity 报告
            string rawDisk = File.ReadAllText(Path.Combine(tmpDir, "state.json"));
            Assert.DoesNotContain("11111111-2222-3333-4444-555555555555", rawDisk);
            Assert.Contains("enc:v1:", rawDisk);
            Assert.Contains("\"score\": 92", rawDisk);

            var reloaded = store.LoadOrCreateDefault();
            var reloadedNode = Assert.Single(reloaded.Nodes, n => n.Id == "vless-1");
            Assert.Equal("11111111-2222-3333-4444-555555555555", reloadedNode.Username);
            Assert.NotNull(reloadedNode.Purity);
            Assert.Equal(92, reloadedNode.Purity!.Score);

            // 损坏的 state.json 必须先备份为 .corrupt-*.bak 再重建默认配置
            File.WriteAllText(Path.Combine(tmpDir, "state.json"), "{ invalid json !!!");
            var recovered = store.LoadOrCreateDefault();
            Assert.NotEmpty(recovered.Seats);
            Assert.Single(Directory.GetFiles(tmpDir, "state.json.corrupt-*.bak"));
        }
        finally
        {
            if (Directory.Exists(tmpDir)) Directory.Delete(tmpDir, true);
        }
    }

    [Fact]
    public void AuditFix_WebDavSync_PreservesQuotaSettings_AndRejectsUnsafeKdfIterations()
    {
        var doc = new HubStateDocument
        {
            QuotaSettings = new QuotaBudgetSettings
            {
                DailyBudgetUsd = 25,
                MonthlyBudgetUsd = 300,
                EnableCopilotQuota = true,
                SeatRules = new Dictionary<string, SeatQuotaRule>(StringComparer.OrdinalIgnoreCase)
                {
                    ["chatgpt"] = new SeatQuotaRule { BillingMode = "budget_usd", DailyBudgetUsd = 15 }
                }
            }
        };
        string encrypted = WebDavSyncService.EncryptDocument(doc, "strong-pass-123");
        var restored = WebDavSyncService.DecryptDocument(encrypted, "strong-pass-123");
        Assert.Equal(25, restored.QuotaSettings.DailyBudgetUsd);
        Assert.Equal(300, restored.QuotaSettings.MonthlyBudgetUsd);
        Assert.True(restored.QuotaSettings.EnableCopilotQuota);
        Assert.Equal(15, restored.QuotaSettings.SeatRules["chatgpt"].DailyBudgetUsd);

        // 篡改 iterations 降级或 CPU DoS 必须被拒绝
        string downgraded = encrypted.Replace("100000", "1");
        Assert.Throws<InvalidDataException>(() => WebDavSyncService.DecryptDocument(downgraded, "strong-pass-123"));
        string dosPayload = encrypted.Replace("100000", "50000000");
        Assert.Throws<InvalidDataException>(() => WebDavSyncService.DecryptDocument(dosPayload, "strong-pass-123"));
    }

    [Fact]
    public void AuditFix_SecurityGuards_BlockEmptyHost_MalformedIpv6_NonHttpOrigin_AndCrlfHost()
    {
        Assert.False(LoopbackSecurityGuard.IsAllowedRequest(null, "GET", null, isApiRoute: true));
        Assert.False(LoopbackSecurityGuard.IsAllowedRequest("", "GET", null, isApiRoute: true));
        Assert.False(LoopbackSecurityGuard.IsAllowedRequest("[::1]evil.com", "GET", null, isApiRoute: true));
        Assert.False(LoopbackSecurityGuard.IsAllowedRequest("127.0.0.1:17880", "POST", "file://127.0.0.1", isApiRoute: true));
        Assert.True(LoopbackSecurityGuard.IsAllowedRequest("[::1]:17880", "POST", "http://[::1]:17880", isApiRoute: true));

        Assert.True(TlsSniInspector.IsValidHostname("api.openai.com"));
        Assert.False(TlsSniInspector.IsValidHostname("api.openai.com\r\nX-Injected: 1"));
        Assert.False(TlsSniInspector.IsValidHostname("evil host"));
    }

    [Fact]
    public void AuditFix_CodexSeatAlias_AndResetSince_WorkEndToEndForChatGptAndCustomRules()
    {
        var now = new DateTimeOffset(2026, 11, 30, 12, 0, 0, TimeSpan.FromHours(8));
        var resetCutoff = now.AddHours(-1);
        var entries = new List<UsageLogEntry>
        {
            new()
            {
                Id = "old-1",
                Timestamp = now.AddHours(-3),
                AppName = "Claude Code",
                Model = "claude-sonnet-4",
                EffectiveInputTokens = 50000,
                OutputTokens = 5000,
                IsPriced = true,
                CostUsd = 10.0
            },
            new()
            {
                Id = "new-1",
                Timestamp = now.AddMinutes(-15),
                AppName = "Claude Code",
                Model = "claude-sonnet-4",
                EffectiveInputTokens = 1000,
                OutputTokens = 500,
                IsPriced = true,
                CostUsd = 1.5
            }
        };

        var doc = new HubStateDocument
        {
            Seats =
            [
                new AppSeat { Id = "chatgpt", Name = "ChatGPT", LocalPort = 17892, Enabled = true },
                new AppSeat { Id = "claude", Name = "Claude", LocalPort = 17891, Enabled = true }
            ],
            QuotaSettings = new QuotaBudgetSettings
            {
                SeatRules = new Dictionary<string, SeatQuotaRule>(StringComparer.OrdinalIgnoreCase)
                {
                    ["claude"] = new SeatQuotaRule
                    {
                        BillingMode = "budget_usd",
                        PrimaryWindowMinutes = 1440,
                        DailyBudgetUsd = 20,
                        ResetSince = resetCutoff
                    }
                }
            }
        };

        var rateLimits = new Dictionary<string, CodexRateLimitSnapshot>(StringComparer.OrdinalIgnoreCase)
        {
            ["codex"] = new CodexRateLimitSnapshot
            {
                SeatKey = "codex",
                PlanType = "plus",
                PrimaryWindowMinutes = 300,
                PrimaryUsedPercent = 42,
                Timestamp = now
            }
        };

        var svc = new UsageStatsService(new SessionLogScanner(Path.GetTempPath()), new ModelPricingCatalog());
        var ov = svc.BuildQuotaOverview(doc, [], takeovers: [], nowOverride: now, entriesOverride: entries, rateLimitsOverride: rateLimits);

        // chatgpt 席位必须成功命中 "codex" 原生配额快照
        var gptCard = Assert.Single(ov.ActiveAgents, a => a.SeatId == "chatgpt");
        Assert.Equal("native_log", gptCard.SourceKind);
        Assert.Equal("PLUS", gptCard.PlanBadge);
        Assert.Contains(gptCard.Windows, w => w.UsedPercent == 42);

        // 自定义预算规则必须尊重 ResetSince（仅计 1.5 美元而非 11.5 美元）
        var claudeCard = Assert.Single(ov.ActiveAgents, a => a.SeatId == "claude");
        Assert.Contains(claudeCard.Windows, w => w.UsedDisplay.Contains("$1.50"));
    }

    [Fact]
    public void AuditFix_ExternalQuota_InstanceRoot_YamlArray_AndLoggerRedaction()
    {
        // 1. 外部配额 CLI 跳过 [INFO] 日志前缀并将小数 utilization 0.42 换算为 42%
        var now = DateTimeOffset.Now;
        string noisyOutput = "[INFO] probing account quota...\n{\"plan\":\"pro\",\"windows\":[{\"label\":\"5h\",\"utilization\":0.42}]}";
        var parsedQuota = ExternalQuotaProviderService.ParseExternalQuotaJson(noisyOutput, "agy", now);
        Assert.NotNull(parsedQuota);
        Assert.Single(parsedQuota!.Windows);
        Assert.Equal(42.0, parsedQuota.Windows[0].UsedPercent);

        // 2. AppInstanceManager 默认 profiles/ 目录允许清理，外部目录仍严格拒绝
        string defaultProfilePath = Path.Combine(AppInstanceManager.GetDefaultManagedProfilesRoot(), "cursor", "inst-abc12345");
        Assert.True(AppInstanceManager.IsInsideManagedInstancesRoot(defaultProfilePath));
        Assert.False(AppInstanceManager.IsInsideManagedInstancesRoot(Path.GetTempPath()));

        // 3. Clash YAML 多行列表（alpn）不拆坏节点 + 折行 Base64 订阅可正常解码
        string clashYaml = """
        proxies:
          - name: HK-HY2
            type: hysteria2
            server: hy2.example.com
            port: 443
            password: secret
            alpn:
              - h3
              - h2
        """;
        var yamlRes = ProxyNodeImporter.Parse(clashYaml, ProxyProtocol.SOCKS5, "test", []);
        Assert.Equal(1, yamlRes.ValidCount);
        Assert.Equal("h3,h2", yamlRes.Items[0].Node!.Extra!["alpn"]);

        // 4. 日志脱敏覆盖 trojan:// 单秘钥 URI、Basic Auth 与 CRLF 注入
        string redacted = HubEventLogger.RedactSecrets("err trojan://my-secret@1.2.3.4:443 Basic dXNlcjpwYXNz\r\nFAKE [INFO]");
        Assert.DoesNotContain("my-secret", redacted);
        Assert.DoesNotContain("dXNlcjpwYXNz", redacted);
        Assert.DoesNotContain("\n", redacted);
        Assert.DoesNotContain("\r", redacted);
    }

    private sealed class DuplexPipeStream : Stream
    {
        private readonly System.IO.Pipelines.Pipe _pipe = new();
        public Stream WriterView { get; }
        public Stream ReaderView { get; }

        public DuplexPipeStream()
        {
            WriterView = _pipe.Writer.AsStream();
            ReaderView = _pipe.Reader.AsStream();
        }

        public override bool CanRead => false;
        public override bool CanSeek => false;
        public override bool CanWrite => false;
        public override long Length => 0;
        public override long Position { get => 0; set { } }
        public override void Flush() { }
        public override int Read(byte[] buffer, int offset, int count) => 0;
        public override long Seek(long offset, SeekOrigin origin) => 0;
        public override void SetLength(long value) { }
        public override void Write(byte[] buffer, int offset, int count) { }
    }
}
