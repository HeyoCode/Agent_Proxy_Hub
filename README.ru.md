<div align="center">

<img src="assets/icon.svg" alt="Agent Proxy Hub Logo" width="84" height="84" />

# Agent Proxy Hub

<p>
  <a href="README.md">简体中文</a> •
  <a href="README.en.md">English</a> •
  <strong>Русский</strong>
</p>

**Кроссплатформенный прокси-шлюз без TUN для AI-приложений · 5-мерный аудит чистоты IP в 1 клик · Мгновенное переключение аккаунтов для 22 AI-инструментов**

*Полностью переписан на **Rust + Tauri v2** (без зависимостей от .NET, размер установщика ~5.6–7 МБ). Выделяет каждому из **22 AI-приложений** (Claude, ChatGPT / Codex, Antigravity, Cursor, Windsurf, Kiro, VS Code Copilot, Zed, Trae, CodeBuddy и др.) собственный чистый резидентный выходной IP. Объединяет **независимое проксирование без TUN, 5-мерную оценку чистоты прокси и анти-утечка аудит в 1 клик, переключение мультиаккаунтов в 1 клик, двойную цепочку с ретранслятором (relay) и умное разделение трафика для экономии резидентного трафика** — забудьте о блокировках аккаунтов, деградации моделей, Cloudflare 1020 и пересечении IP с Clash.*

<p>
  <a href="https://github.com/HeyoCode/Agent_Proxy_Hub/releases/latest">
    <img src="https://img.shields.io/github/v/release/HeyoCode/Agent_Proxy_Hub?include_prereleases&style=for-the-badge&color=4A56E2&label=Latest%20Release" alt="Latest Release" />
  </a>
  <a href="https://github.com/HeyoCode/Agent_Proxy_Hub/stargazers">
    <img src="https://img.shields.io/github/stars/HeyoCode/Agent_Proxy_Hub?style=for-the-badge&color=F59E0B&label=Stars" alt="GitHub Stars" />
  </a>
  <a href="https://github.com/HeyoCode/Agent_Proxy_Hub/releases">
    <img src="https://img.shields.io/github/downloads/HeyoCode/Agent_Proxy_Hub/total?style=for-the-badge&color=10B981&label=Downloads" alt="Downloads" />
  </a>
</p>

<p>
  <img src="https://img.shields.io/badge/Rust-Edition%202024-EA580C?style=flat-square&logo=rust&logoColor=white" alt="Rust" />
  <img src="https://img.shields.io/badge/Tauri-v2-24C8DB?style=flat-square&logo=tauri&logoColor=white" alt="Tauri v2" />
  <img src="https://img.shields.io/badge/React-19-149ECA?style=flat-square&logo=react&logoColor=white" alt="React 19" />
  <img src="https://img.shields.io/badge/TypeScript-5.7-3178C6?style=flat-square&logo=typescript&logoColor=white" alt="TypeScript" />
  <img src="https://img.shields.io/badge/Windows-10%20%2F%2011%20x64-0078D6?style=flat-square&logo=windows&logoColor=white" alt="Windows" />
  <img src="https://img.shields.io/badge/macOS-Apple%20Silicon-18181B?style=flat-square&logo=apple&logoColor=white" alt="macOS" />
  <img src="https://img.shields.io/badge/Zero_MITM-TLS%201.3%20E2E-059669?style=flat-square" alt="Zero MITM" />
  <a href="LICENSE">
    <img src="https://img.shields.io/badge/License-PolyForm%20Noncommercial%201.0.0-E11D48?style=flat-square" alt="PolyForm Noncommercial 1.0.0" />
  </a>
</p>

<p>
  <a href="#-официальные-ссылки-для-скачивания">Скачать</a> •
  <a href="#-важно-запускайте-приложения-через-agent-proxy-hub">Правила запуска</a> •
  <a href="#-почему-agent-proxy-hub">Преимущества</a> •
  <a href="#-контроль-страны--5-мерная-оценка-чистоты">Защита от банов</a> •
  <a href="#-архитектура-без-tun-и-умное-разделение-трафика">Архитектура</a> •
  <a href="#-поддерживаемые-ai-приложения-22-слота">22 приложения</a> •
  <a href="#-скриншоты">Скриншоты</a> •
  <a href="#-быстрый-старт-за-3-шага">Быстрый старт</a> •
  <a href="#-сборка-из-исходников-и-локальный-api">Сборка и API</a> •
  <a href="#-частые-вопросы-faq">FAQ</a> •
  <a href="CHANGELOG.md">История изменений</a>
</p>

</div>

---

## 📥 Официальные ссылки для скачивания

Всегда скачивайте установщики только с **официальной страницы GitHub Releases** — не используйте непроверенные сторонние сборки:

- **Последняя версия**: 👉 [**GitHub Releases Latest**](https://github.com/HeyoCode/Agent_Proxy_Hub/releases/latest)
- **Все релизы**: 👉 [**All Releases**](https://github.com/HeyoCode/Agent_Proxy_Hub/releases)

| Платформа | Официальный файл | Размер / Требования | Особенности |
| :--- | :--- | :--- | :--- |
| **Windows 10 / 11 (x64)** | `AgentProxyHub-Setup-v<version>-win-x64.exe` | **~6.3 МБ** · Без .NET | Установка на уровне пользователя без прав администратора, включает CLI `aph.exe`, портативный режим `/PORTABLE=1`, тихий автозапуск в трей и **автообновление в 1 клик с проверкой SHA-256** |
| **macOS (Apple Silicon)** | `AgentProxyHub-v<version>-macos-arm64.dmg` | **~8.3 МБ** · Нативный arm64 | Нативный клиент в строке меню, включает CLI `aph`, перетащите в `Applications` (при предупреждении Gatekeeper выполните `xattr -cr /Applications/AgentProxyHub.app`) |
| **Контрольные суммы** | `SHA256SUMS.txt` | В каждом релизе | Проверка целостности установщика перед запуском |

> [!TIP]
> Пользователи предыдущих версий (`v0.8.x` и `v2.x`) могут обновиться прямо внутри программы в 1 клик — все прокси-узлы, пулы аккаунтов, зашифрованное хранилище ключей и настройки сохраняются автоматически.

---

## 🚨 Важно: запускайте приложения через Agent Proxy Hub

> [!CAUTION]
> **ОБЯЗАТЕЛЬНО К ПРОЧТЕНИЮ: для корректной работы независимого прокси и защиты от утечек AI-приложения необходимо запускать именно через Agent Proxy Hub!**
>
> Программа принципиально работает **без TUN-адаптера**, **не меняет системный глобальный прокси** и **не перехватывает ваш обычный трафик**:
> - ❌ **Если открыть приложение с рабочего стола / меню «Пуск» / обычного терминала**: процесс НЕ подключится к выделенному прокси-порту. Трафик пойдёт напрямую или через общий узел Clash / Mihomo — **независимый прокси не сработает, и возникнет риск пересечения IP и блокировки аккаунта**.
> - ✅ **Правильный способ запуска (выберите любой)**:
>   1. **Нажимайте кнопку запуска («专线启动» / Launch) внутри Agent Proxy Hub** (на главной панели или в меню трея), либо используйте команду `aph launch <seatId>`;
>   2. **Для десктопных IDE и клиентов**: после нажатия **«Перехват в 1 клик» (Takeover)**, если приложение уже было открыто, **полностью закройте все его процессы (включая значок в системном трее)**, а затем запустите его заново из Agent Proxy Hub, чтобы 100% дочерних процессов и `language_server` пошли через выделенный порт;
>   3. **Для CLI-агентов (Claude Code / Codex / Gemini CLI и др.) и мульти-профилей**: всегда открывайте управляемый терминал через **кнопку запуска в Agent Proxy Hub** или сгенерированный **изолированный скрипт запуска**, а не в обычной командной строке.

Почему запуск именно через Agent Proxy Hub критически важен — при каждом управляемом запуске автоматически выполняются 4 уровня защиты:

| Этап защиты при запуске | Обычный запуск с рабочего стола | Запуск через Agent Proxy Hub |
| :--- | :---: | :---: |
| **1. Жёсткий контроль страны выхода** | ❌ Без проверки; неверный регион палится первым же запросом | ✅ Реальная проверка страны выхода до старта; жёсткая блокировка при дрейфе или оффлайне |
| **2. Изолированный локальный порт** | ❌ Общий системный прокси / Clash IP для всех программ | ✅ Выделенный смешанный порт `:17891–17912` (или `:17920+` для мульти-окон) |
| **3. Защита от утечки WebRTC и часовой пояс** | ❌ Утечка реального IP по UDP / расхождение `TZ` со страной IP | ✅ Автоинъекция `--force-webrtc-ip-handling-policy=disable_non_proxied_udp` и выравнивание `TZ` |
| **4. Привязка к физическому NIC + Fail-Close** | ❌ При обрыве возможен тихий откат на реальный IP | ✅ Полный обход Clash TUN; при сбое узла трафик жёстко блокируется (Fail-Close) |

---

## ✨ Почему Agent Proxy Hub

### Сравнение с традиционными прокси-клиентами

| Проблема | Обычный Clash / Mihomo / Глобальный TUN | Agent Proxy Hub |
| :--- | :--- | :--- |
| **Обычный интернет и AI мешают друг другу** | Глобальный прокси или TUN затрагивает браузер, игры и рабочие сервисы | **Независимый прокси без TUN**: сокет привязан напрямую к физической сетевой карте; ноль конфликтов с Clash / Surge |
| **Изоляция нескольких AI и аккаунтов** | Все AI сидят на одном IP — бан одного тянет остальные | **22 независимых порта + мульти-профили `:17920+` + переключение мультиаккаунтов в 1 клик** |
| **Качество IP и риск-контроль** | Выбор узла вслепую приводит к бану на датацентр-IP или CF 1020 | **5-мерная оценка чистоты в 1 клик + 5-мерный анти-утечка аудит + контроль страны** |
| **Медленный резидентный прокси / обрывы** | Прямое соединение тормозит, при сбое нужно переключать вручную | **Двойная цепочка с быстрым ретранслятором (relay) + явный резерв (fallback) + тихий мониторинг каждые 5 мин** |
| **Дорогой резидентный трафик** | `npm / pip / git / docker` мгновенно сжигают дорогой трафик | **Умное разделение трафика**: AI-ядро жёстко на резидентном IP, загрузки пакетов — на быстрый серверный узел |
| **Нагрузка на систему** | Сложные правила или тяжёлый фон с высоким расходом ОЗУ | **Нативное ядро Rust + Tauri v2**, установщик ~5.6–7 МБ, мгновенный старт и минимум CPU/RAM |

---

### Шесть ключевых преимуществ

<table>
  <tr>
    <td width="50%" valign="top">
      <h3>🛡️ 1. Независимый прокси без TUN · Прямая привязка к NIC</h3>
      <p><strong>Без виртуальных TUN-драйверов, без правки системного прокси и без прав администратора.</strong> Сокеты привязываются напрямую к физическому Ethernet/Wi-Fi (Windows <code>IP_UNICAST_IF</code>, macOS <code>IP_BOUND_IF</code>), автоматически обходя <code>Wintun / Mihomo / Clash / utun / Tailscale / VMware</code>. Встроены <strong>восстановление TLS SNI</strong>, <strong>шифрованный DoH через физический NIC</strong>, <strong>очистка Fake-IP (<code>198.18.0.0/15</code>)</strong> и жёсткий <strong>Fail-Close</strong>.</p>
    </td>
    <td width="50%" valign="top">
      <h3>🎯 2. 5-мерная оценка прокси и анти-утечка аудит в 1 клик</h3>
      <p><strong>Работает из коробки без API-ключей.</strong> Агрегирует <code>proxycheck.io</code> + <strong>Spamhaus ZEN DNSBL</strong> + DoH PTR + <code>PeeringDB</code> + <code>RIPEstat</code> (опционально <code>IPQS</code> / <code>ipapi.is</code>) в <strong>5-мерный рейтинг 0–100 (S/A/B/C)</strong>. Выявляет поддельные ISP-записи, датацентр/VPN IP, трансграничные анонсы и совпадения IP между слотами, предлагает <strong>замену на чистый узел в 1 клик</strong>, а также проводит <strong>5-мерный аудит утечек по слоту</strong>.</p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>🔄 3. Переключение мультиаккаунтов в 1 клик и мульти-окна</h3>
      <p>Единый пул аккаунтов для <strong>20 платформ / 22 AI-слотов</strong> (Antigravity, Claude Code, Codex, Gemini CLI, Cursor, Copilot, Kiro, Windsurf, Zed, Trae, CodeBuddy и 9 CLI): OAuth-авторизация, захват локальных сессий, пакетный импорт и <strong>атомарное переключение в 1 клик</strong>. Встроена <strong>4-уровневая защита Refresh Token от отзыва</strong> (мьютекс обновления, ленивое обновление, атомарная запись ротации на диск, 7-дневный keep-alive + настраиваемый редкий опрос квот неактивных аккаунтов) и изоляция мульти-профилей <code>:17920+</code>.</p>
    </td>
    <td width="50%" valign="top">
      <h3>🔀 4. Двойная цепочка (Relay) и явное резервирование</h3>
      <p>Для каждого AI-слота можно настроить <strong>быстрый входной ретранслятор</strong> (CN2 / Trojan / VLESS Reality / Hysteria2 / TUIC / SS-2022 / WireGuard / SOCKS5 / HTTP) перед <strong>чистым статичным резидентным выходом</strong> — высокая скорость без потери чистоты IP. Поддерживается <strong>явный резервный узел (<code>FallbackNodeId</code>)</strong> с автопереключением (Основной → Резерв → Топ-3 в группе), мониторинг <strong>P95 джиттера и потерь</strong>, <strong>тихая проверка каждые 5 минут</strong> и блокировка дрейфа подписок.</p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>💸 5. Умное разделение трафика · Экономия и скорость</h3>
      <p>Для каждого слота можно указать дополнительный <strong>узел для dev-загрузок</strong>: ключевые домены AI и авторизации (OpenAI, ChatGPT, Anthropic, Claude, Google, Cursor, Windsurf, Grok, Auth0, Stripe, Cloudflare challenges) <strong>жёстко закреплены за чистым резидентным каналом</strong>, а тяжёлые загрузки (<code>GitHub / npm / PyPI / crates.io / VS Code Marketplace / Docker / HuggingFace / Homebrew</code>) автоматически направляются через быстрый недорогой серверный узел.</p>
    </td>
    <td width="50%" valign="top">
      <h3>⚡ 6. Лёгкий Rust-клиент и телеметрия токенов без MITM</h3>
      <p>Нативный <strong>Rust + Tauri v2</strong> (~5.6–7 МБ, минимальное потребление ОЗУ/CPU): безрамочное окно, быстрая панель в трее, плавающий мини-монитор поверх окон, режим маскировки Privacy Shield, CLI <code>aph</code>, генератор Remote-SSH туннелей и <strong>шифрованная синхронизация WebDAV (AES-256-GCM)</strong>. Без MITM-расшифровки читает локальные логи и показывает чистый расход подписки, индикатор контекста 512K/1M, официальные лимиты 5h/7d и тепловую карту за 365 дней.</p>
    </td>
  </tr>
</table>

---

## 🛡️ Контроль страны × 5-мерная оценка чистоты

<p align="center">
  <img src="docs/screenshots/purity-country-guard-promo.png" alt="Архитектура защиты: контроль страны выхода и 5-мерная оценка чистоты прокси" width="100%" />
</p>
<p align="center"><sub><strong>Проверка до привязки → Жёсткий барьер до старта → Аудит в работе</strong> · Три рубежа защиты от банов и Cloudflare 1020</sub></p>

Один уровень проверки всегда оставляет уязвимости: **проверка только страны** пропускает грязные датацентр/VPN IP, а **только статический рейтинг** не защищает от дрейфа подписки или утечек DNS/WebRTC. Agent Proxy Hub объединяет все 3 рубежа:

| Этап | Механизм | Какую угрозу закрывает |
| :--- | :--- | :--- |
| **1. Отбор узла (до привязки)** | **5-мерная оценка чистоты (0–100 / S·A·B·C)**<br/>Без ключей: `proxycheck.io` + `Spamhaus ZEN DNSBL` + DoH PTR + `PeeringDB` + `RIPEstat` (опционально `IPQS` / `ipapi.is`) | Отсекает датацентры, VPN и поддельные записи PeeringDB; отличает **чистый резидентный ISP** от грязного IP; выявляет трансграничные IP и совпадения IP между слотами с **переключением на чистый узел в 1 клик**. |
| **2. Барьер старта (до запуска)** | **Жёсткий контроль страны (`ExpectedCountryCode`)** + **управляемый запуск** | Даже если обновление подписки или failover сместит выход в неподдерживаемый регион, **запуск блокируется до отправки первого API-запроса**. |
| **3. Аудит в работе** | **5-мерный анти-утечка аудит слота** + **WebRTC / TZ / STUN / Fail-Close** | За один тест проверяет: ① репутацию IP и Spamhaus/FraudScore; ② доступность AI API и CF-щит; ③ утечки рекурсивного DNS; ④ совпадение часового пояса / WebRTC / `TZ`; ⑤ потоки, STUN (`3478`/`19302`) и коллизии IP между аккаунтами. |

---

## 🧭 Архитектура без TUN и умное разделение трафика

```mermaid
flowchart LR
    subgraph LAUNCH["Шаг 1: Запуск через Agent Proxy Hub (Контроль страны + защита WebRTC/TZ)"]
        A1["Claude Code (:17891)<br/>Claude Desktop (:17895)"]
        A2["Codex CLI (:17892)<br/>ChatGPT Desktop (:17912)"]
        A3["Antigravity (:17893)<br/>Cursor / Windsurf / Kiro (:17894~17911)"]
        A4["Пул мультиаккаунтов<br/>+ Мульти-профили (:17920+)"]
    end

    subgraph CORE["Agent Proxy Hub Core (Rust + Tauri v2 · 127.0.0.1:17880)"]
        IN["Многопортовый смешанный прокси<br/>HTTP / SOCKS5 / SOCKS4 на одном порту"]
        SNI["TLS SNI + шифрованный DoH<br/>Очистка Fake-IP 198.18.x.x + аудит STUN"]
        SPLIT["Умное разделение + Failover<br/>AI-ядро на резидентном IP · Загрузки на DC<br/>Основной -> Резерв -> Группа · Fail-Close"]
        NIC["Прямая привязка к физическому NIC<br/>Windows IP_UNICAST_IF / macOS IP_BOUND_IF"]
    end

    subgraph NET["Прямой аппаратный выход (все виртуальные туннели обойдены)"]
        R1["Опциональный быстрый ретранслятор<br/>CN2 / Trojan / Reality / Hy2 / SS-2022"]
        N1["Чистый резидентный выход<br/>AI-ядро и авторизация жёстко здесь"]
        N2["Быстрый серверный узел<br/>GitHub / npm / PyPI / Docker / Плагины"]
    end

    TUN["Clash / Mihomo / Wintun / utun<br/>Автоматически обойдён · Ноль конфликтов"] -. 0 байт трафика .-x NIC

    A1 & A2 & A3 & A4 --> IN --> SNI --> SPLIT --> NIC
    NIC -->|AI-трафик| R1 --> N1
    NIC -->|Dev-загрузки| N2

    style TUN fill:#fff1f0,stroke:#f27973,stroke-dasharray: 5 5,color:#b42318
    style NIC fill:#eef2ff,stroke:#4a56e2,color:#1e293b
    style N1 fill:#ecfdf5,stroke:#10b981,color:#065f46
    style N2 fill:#eff6ff,stroke:#3b82f6,color:#1e40af
```

---

## 🎯 Поддерживаемые AI-приложения (22 слота)

> Каждый слот слушает **универсальный смешанный порт** (`HTTP / SOCKS5 / SOCKS4`), автоматически создаёт резервную копию конфигов перед изменением (сохраняя комментарии JSONC), поддерживает откат в 1 клик, автосортировку по частоте использования и ручную сортировку перетаскиванием.

### Основные десктопные клиенты и IDE (12 приложений)

| Приложение | `seatId` | Порт | Перехват и управляемый запуск |
| :--- | :--- | :---: | :--- |
| **Claude (Code CLI)** | `claude` | `:17891` | Безопасное обновление `~/.claude/settings.json` + управляемый запуск CLI + переключение аккаунтов в 1 клик |
| **ChatGPT (Codex CLI)** | `chatgpt` | `:17892` | Изолированный скрипт терминала + переключение аккаунтов в 1 клик + официальные квоты 5h/7d |
| **Antigravity** | `agy` | `:17893` | Самовосстанавливающийся лаунчер с **150ms-проверкой порта** (не убивает активные сессии) + пул аккаунтов |
| **Cursor** | `cursor` | `:17894` | Патч `User/settings.json` с сохранением комментариев + управляемый запуск + атомарная смена в `state.vscdb` |
| **Claude Desktop** | `claude-desktop` | `:17895` | Инъекция `--proxy-server` и флагов защиты от WebRTC при управляемом запуске |
| **ChatGPT Desktop** | `chatgpt-desktop` | `:17912` | Отделён от Codex CLI; поддержка версий MSIX Store и обычных установок + мульти-профили |
| **Windsurf** | `windsurf` | `:17906` | Патч `settings.json` с сохранением комментариев + управляемый запуск + OAuth-переключение аккаунтов |
| **Kiro** | `kiro` | `:17907` | Патч `settings.json` + переключение аккаунтов AWS OIDC с защитой от заблокированных профилей |
| **VS Code Copilot** | `vscode-copilot` | `:17908` | Патч `Code/User/settings.json` + переключение аккаунтов через GitHub Device Code |
| **Zed** | `zed` | `:17909` | Поддержка `zed/settings.json` + переменные среды + переключение аккаунтов с RSA-OAEP |
| **Trae** | `trae` | `:17910` | Патч `settings.json` + переключение аккаунтов для версий Global / CN |
| **CodeBuddy** | `codebuddy` | `:17911` | Поддержка IDE `settings.json` и CLI + переключение аккаунтов Global / CN |

### Расширенные CLI / Agent-инструменты (10 приложений — изолированный запуск + пул API-ключей)

| Приложение | `seatId` | Порт | Команда | Приложение | `seatId` | Порт | Команда |
| :--- | :--- | :---: | :---: | :--- | :--- | :---: | :---: |
| **Gemini CLI** | `gemini-cli` | `:17896` | `gemini` | **Pi** | `pi` | `:17901` | `pi` |
| **Grok Build** | `grok-build` | `:17897` | `grok` | **MiniMax Code** | `minimax-code` | `:17902` | `minimax` |
| **OpenCode** | `opencode` | `:17898` | `opencode` | **Kimi Code** | `kimi-code` | `:17903` | `kimi` |
| **OpenClaw** | `openclaw` | `:17899` | `openclaw` | **DeepSeek Harness** | `deepseek-harness` | `:17904` | `deepseek` |
| **Hermes** | `hermes` | `:17900` | `hermes` | **Oh My Pi** | `oh-my-pi` | `:17905` | `omp` |

> [!IMPORTANT]
> **Напоминание**:
> 1. **Десктопные клиенты и IDE** (Antigravity, Claude Desktop, ChatGPT Desktop, Cursor и др.): после включения перехвата **полностью закройте запущенное приложение (включая иконку в трее)**, а затем откройте его через Agent Proxy Hub.
> 2. **CLI-инструменты** (Claude Code, Codex, Gemini CLI и др.): запускайте только через кнопку запуска в Agent Proxy Hub или сгенерированный изолированный скрипт — в обычном терминале независимый прокси не подхватится.

---

## 🖼️ Скриншоты

### 1. Главная панель · 22 независимых AI-слота, маршрутизация и 5-мерный аудит

<p align="center">
  <img src="docs/screenshots/dashboard-dark.png" alt="Тёмная главная панель Agent Proxy Hub" width="100%" />
</p>
<p align="center"><sub><strong>Тёмная панель управления</strong> · Привязка к физическому NIC в обход виртуальных туннелей, 22 изолированных AI-слота и правый инспектор для аккаунтов, relay/fallback/split-маршрутизации, 5-мерного аудита и трафика в реальном времени</sub></p>

### 2. Пул прокси · 5-мерная оценка чистоты в 1 клик, предупреждения и квоты подписок

<p align="center">
  <img src="docs/screenshots/nodes-pool.png" alt="Пул прокси и 5-мерная оценка чистоты Agent Proxy Hub" width="100%" />
</p>
<p align="center"><sub><strong>Пул прокси</strong> · Кнопка проверки чистоты в 1 клик, бейджи оценок S/A/B/C с подробной 5-мерной диагностикой, контроль страны и замена рискованного узла на чистый в 1 клик</sub></p>

### 3. Телеметрия без MITM · Расход подписки, индикатор контекста и реальные квоты

<p align="center">
  <img src="docs/screenshots/usage-stats.png" alt="Статистика расхода и квот без MITM в Agent Proxy Hub" width="100%" />
</p>
<p align="center"><sub><strong>Статистика и квоты</strong> · Без MITM-расшифровки: чистый режим подписки, индикаторы контекста 512K/1M, официальные окна квот 5h/7d, рейтинг проектов и тепловая карта за 365 дней</sub></p>

<details>
<summary>☀️ <strong>Развернуть: Светлая тема и быстрая панель в трее</strong></summary>
<br />
<p align="center">
  <img src="docs/screenshots/dashboard-light.png" alt="Светлая тема главной панели" width="100%" />
</p>
<p align="center">
  <img src="docs/screenshots/tray-quick-panel.png" alt="Быстрая панель в системном трее" width="420" />
</p>
</details>

---

## 🚀 Быстрый старт за 3 шага

### Шаг 1: Скачайте и установите
Перейдите на [**GitHub Releases Latest**](https://github.com/HeyoCode/Agent_Proxy_Hub/releases/latest):
- **Windows**: запустите `AgentProxyHub-Setup-v<version>-win-x64.exe` (без прав администратора, включает `aph.exe`)
- **macOS**: откройте `AgentProxyHub-v<version>-macos-arm64.dmg` и перетащите `AgentProxyHub.app` в папку `Applications`. Поскольку сборка с открытым исходным кодом подписана ad-hoc без платного нотариального заверения Apple, если при первом запуске macOS пишет «повреждено», выполните в Терминале `xattr -cr /Applications/AgentProxyHub.app`.

### Шаг 2: Импортируйте прокси и запустите 5-мерную проверку чистоты
1. В разделе **Пул прокси → Пакетный импорт** вставьте резидентные узлы (`SOCKS5 / HTTP(S) / Trojan / SS / SS-2022 / VLESS / Hysteria2 / TUIC / WireGuard`) или URL **подписок** (авторазбор Clash YAML / Base64 и остатка трафика).
2. Нажмите **Проверка чистоты (Purity Check)**, чтобы сразу выделить чистые резидентные узлы уровня **S / A**.
3. Выберите нужное AI-приложение и в правом инспекторе настройте:
   - **Основной выход**: привяжите чистый резидентный узел;
   - **Входной ретранслятор (опционально)**: ускорьте канал без потери чистоты выходного IP;
   - **Явный резерв (опционально)**: автоматическое переключение при сбое;
   - **Умное разделение трафика (опционально)**: быстрый серверный узел для загрузок GitHub / npm / PyPI / Docker;
   - **Контроль страны (рекомендуется)**: зафиксируйте нужную страну (например, `US / JP / SG`).

### Шаг 3: Включите перехват и запустите приложение через Agent Proxy Hub (ключевой шаг!)
1. Если приложение уже запущено, **полностью закройте его** (включая значок в трее);
2. Нажмите **Перехват в 1 клик** (и при желании выполните **5-мерный аудит утечек в 1 клик**);
3. Нажмите **Запуск** внутри Agent Proxy Hub (или переключите аккаунт в **Пуле аккаунтов** и запустите) — в правом инспекторе сразу появятся скорость канала и аудит SNI-соединений.

<details>
<summary>⌨️ <strong>Шпаргалка по CLI <code>aph</code> и Remote-SSH</strong></summary>

```powershell
# Статус шлюза, привязанная физическая сетевая карта и активные слоты
aph status --json

# Список всех 22 слотов и их портов / резервов
aph seats

# Привязка основного узла, явного резерва и входного ретранслятора
aph bind agy <primaryNodeId> --fallback <backupNodeId> --relay <relayNodeId>

# Проверка доступности и 5-мерная оценка чистоты всех узлов
aph verify --all
aph purity --all

# Перехват и управляемый запуск приложения через Agent Proxy Hub (рекомендуется)
aph takeover cursor on
aph launch cursor

# Сброс точки отсчёта при смене аккаунта, автообновление и очистка бэкапов
aph reset-since claude
aph update --upgrade
aph cleanup --json
```

```bash
# Обратный туннель Remote-SSH (CLI на удалённом сервере использует ваш локальный чистый канал)
ssh -N -R 127.0.0.1:17891:127.0.0.1:17891 dev@your-remote-server
```

</details>

<details>
<summary>📋 <strong>Примеры поддерживаемых форматов импорта (L1/L2, дедупликация и IPv6)</strong></summary>

```text
# L1 Нативное ядро Rust (без внешних зависимостей)
socks5://user1:pass1@38.154.227.14:1080#US-Residential-01
http://user2:pass2@104.221.88.19:8080#US-Dedicated-HTTP
https://user3:pass3@proxy.example.com:443#JP-TLS-Line
trojan://your-password@hk.example.com:443?sni=hk.example.com#HK-CN2-Trojan-Relay
ss://YWVzLTI1Ni1nY206cGFzc3dvcmQ=@jp.example.com:8388#JP-SS-Relay

# L2 Современные протоколы (sidecar sing-box по требованию, привязка к NIC + шифрованный DoH)
vless://uuid@example.com:443?security=reality&sni=www.apple.com&pbk=xxx&sid=01#JP-Reality
hysteria2://auth@hy2.example.com:443/?sni=hy2.example.com#US-Hy2-Fast
tuic://uuid:pass@tuic.example.com:443?congestion_control=bbr#SG-TUIC
wireguard://privkey@wg.example.com:51820?publickey=pubkey&address=10.0.0.2/32#Home-WG

# Краткий формат через двоеточие и IPv6 в квадратных скобках
133.167.44.91:10808:agy:jp999#JP-NTT-03
socks5://u6:p6@[2001:db8::1]:1080#IPv6-DualStack
```

</details>

---

## 🛠️ Сборка из исходников и локальный API

### Структура Workspace (Rust + Tauri v2)

```text
Agent_Proxy_Hub/
├── Cargo.toml                          # Манифест Rust 2024 Workspace
├── CHANGELOG.md                        # История релизов
├── LICENSE                             # Лицензия PolyForm Noncommercial 1.0.0
├── crates/
│   ├── aph-core/                       # Модели, хранилище DPAPI/AES-256-GCM, логи, обновления и WebDAV
│   ├── aph-net/                        # Привязка NIC, смешанный прокси, dev-split, 5D-оценка и sing-box sidecar
│   ├── aph-apps/                       # Перехват/запуск 22 приложений, мульти-профили и пул аккаунтов 20 платформ
│   ├── aph-telemetry/                  # Телеметрия логов/SQLite без MITM, тарифы и официальные квоты 5h/7d
│   ├── aph-host/                       # Локальный REST API (Axum 0.8) + /ws/events (127.0.0.1:17880)
│   └── aph-cli/                        # Автономный CLI aph (клиент loopback с no_proxy)
├── src-tauri/                          # Десктопный хост Tauri v2, системный трей и плавающий мини-монитор
├── web/                                # Фронтенд React 19 + TypeScript 5.7 + Vite 6
├── installer/                          # Скрипты сборки Windows Inno Setup 6 и macOS DMG
└── docs/screenshots/                   # Иллюстрации для README
```

### Компиляция, тесты и запуск

```powershell
# 1. Сборка фронтенда (вывод в web/dist)
pnpm --dir web install --frozen-lockfile
pnpm --dir web build

# 2. Запуск всех автотестов Rust Workspace
cargo test --workspace

# 3. Запуск нативного десктопного приложения (Tauri v2 + Rust)
cargo run --release -p agent-proxy-hub

# 4. Или запуск автономного CLI aph
cargo run --release -p aph-cli -- status --json
```

<details>
<summary>📦 <strong>Сборка установщика Windows / образа macOS Apple Silicon DMG</strong></summary>

```powershell
# Однофайловый установщик Windows (требуется Inno Setup 6)
powershell -ExecutionPolicy Bypass -File .\installer\windows\build-installer-rust.ps1 -Version 2.6.3
```

```bash
# Образ macOS Apple Silicon DMG (поддерживается кросс-компиляция с Intel Mac)
chmod +x installer/macos/build-dmg-rust.sh
./installer/macos/build-dmg-rust.sh aarch64-apple-darwin 2.6.3
```

</details>

<details>
<summary>🔌 <strong>Обзор локального REST API (<code>127.0.0.1:17880</code>, защита loopback Host / Origin)</strong></summary>

| Раздел | Основные эндпоинты | Описание |
| :--- | :--- | :--- |
| **Состояние и Push** | `GET /api/health`, `WS /ws/events`, `GET /api/overview` | Проверка доступности, push-события WebSocket и полный снимок состояния |
| **Узлы и чистота** | `POST /api/nodes/{batch-import,verify-all,purity-all}`, `POST /api/nodes/{id}/{verify,purity}` | Импорт протоколов, прямая проверка и 5-мерная оценка чистоты |
| **Подписки** | `GET/POST /api/subscriptions`, `POST /api/subscriptions/{id}/refresh` | Синхронизация подписок, парсинг трафика и блокировка дрейфа |
| **Слоты и риски** | `PUT /api/seats/{id}`, `POST /api/seats/{id}/{takeover,launch,restart,check-country,verify-tunnel,risk-check}` | Настройка прокси/relay/fallback/split, перехват, запуск и **5-мерный анти-утечка аудит** |
| **Пул аккаунтов** | `GET /api/accounts/platforms`, `GET /api/accounts/{platform}`, `POST /api/accounts/{platform}/{id}/{refresh,switch}` | OAuth/захват/импорт для 20 платформ, обновление квот и атомарное переключение в 1 клик |
| **Изоляция** | `GET/POST /api/instances`, `POST /api/instances/{id}/launch`, `GET/PUT /api/isolation` | Мульти-профили, блокировка физического NIC, настройки WebRTC и `TZ` |
| **Статистика и синк** | `GET /api/stats/dashboard`, `POST /api/stats/quota-refresh`, `POST /api/webdav/{test,push,pull}` | Статистика без MITM, живые квоты и WebDAV-синхронизация (AES-256-GCM) |
| **Обновления** | `GET /api/system/update-check`, `POST /api/system/upgrade`, `POST /api/maintenance/cleanup` | Проверка релизов GitHub, обновление по SHA-256 и очистка старых бэкапов |

</details>

---

## ❓ Частые вопросы (FAQ)

<details>
<summary><strong>1. Я настроил узел, почему AI-приложение не использует независимый прокси при запуске с рабочего стола?</strong></summary>

Потому что Agent Proxy Hub **не изменяет системный глобальный прокси и не устанавливает TUN-интерфейс** — обычные процессы, запущенные в обход программы, не перехватываются. Убедитесь, что вы:
1. Включили **Перехват в 1 клик** (где применимо) и **полностью закрыли все старые окна и фоновые процессы в трее**;
2. **Запустили приложение из Agent Proxy Hub** (кнопкой запуска, изолированным скриптом или через `aph launch <seatId>`);
3. Проверили скорость и список последних SNI-соединений в правом инспекторе.

</details>

<details>
<summary><strong>2. Будет ли конфликт с Clash / Clash Verge / Mihomo / Surge?</strong></summary>

**Нет.** Agent Proxy Hub никогда не трогает глобальные настройки прокси Windows/macOS и конфиги Clash. Сокеты привязываются напрямую к физической сетевой карте в обход `Wintun / Mihomo / utun`, поэтому браузер продолжает работать через Clash, а AI-приложения — через свои независимые каналы.

</details>

<details>
<summary><strong>3. Не отправит ли «Умное разделение трафика» вход или чаты Claude / ChatGPT через серверный узел?</strong></summary>

**Исключено.** Все ключевые домены AI, авторизации и антибот-проверок (`openai.com`, `chatgpt.com`, `anthropic.com`, `claude.ai`, `googleapis.com`, `cursor.com`, `windsurf.com`, `auth0.com`, `stripe.com`, `challenges.cloudflare.com` и др.) **жёстко заблокированы на основном чистом резидентном канале**. На дешёвый серверный узел уходят только явно указанные высоконагруженные dev-домены (GitHub, npm, PyPI, crates.io, магазины расширений, Docker, HuggingFace и др.).

</details>

<details>
<summary><strong>4. Не приведёт ли переключение мультиаккаунтов в 1 клик к отзыву Refresh Token?</strong></summary>

Реализована **4-уровневая защита Refresh Token**: ① мьютекс на каждый аккаунт исключает гонку ротации токенов; ② ленивое обновление переиспользует действующий Access Token (>5 мин запаса) без траты RT; ③ перед обновлением подтягивается свежий RT с диска, а после ротации новый RT атомарно записывается обратно; ④ для спящих аккаунтов работает 7-дневный keep-alive через привязанный выход, а частоту обновления квот неактивных аккаунтов можно задать отдельно (`только 7-дневный keep-alive` / `30m` / `1h` / `3h` / `6h` / `12h` / `24h`).

</details>

<details>
<summary><strong>5. Какая связка лучше всего защищает Claude / ChatGPT от банов и Cloudflare 1020?</strong></summary>

1. Запустите **Проверку чистоты** в пуле прокси и назначьте чувствительным AI-слотам узлы уровня **S (чистый резидентный ISP)** или **A**, не допуская совпадения выходного IP у разных аккаунтов;
2. Если резидентный узел медленный, добавьте перед ним быстрый **Входной ретранслятор (Relay)** (например, HK/JP CN2), а для загрузки пакетов подключите **Умное разделение трафика**;
3. Включите **Жёсткий контроль страны** (`US` / `JP`), прогоните **5-мерный аудит утечек в 1 клик** и всегда запускайте приложение через Agent Proxy Hub.

</details>

---

## 📈 Star History

<div align="center">
  <a href="https://star-history.com/#HeyoCode/Agent_Proxy_Hub&Date">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=HeyoCode/Agent_Proxy_Hub&type=Date&theme=dark" />
      <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/svg?repos=HeyoCode/Agent_Proxy_Hub&type=Date" />
      <img alt="Star History Chart" src="https://api.star-history.com/svg?repos=HeyoCode/Agent_Proxy_Hub&type=Date" width="760" />
    </picture>
  </a>
</div>

---

## 📜 Лицензия (Некоммерческая)

Проект распространяется под некоммерческой лицензией [**PolyForm Noncommercial License 1.0.0**](LICENSE):

- ✅ **Разрешено**: личное обучение, исследования, тестирование, повседневное некоммерческое использование, а также некоммерческая модификация и распространение с сохранением данного уведомления о лицензии.
- ❌ **Запрещено**: продажа, платное распространение/переупаковка, коммерческий SaaS-хостинг, включение в коммерческое ПО или коммерческое использование внутри компаний без письменного разрешения автора ([@HeyoCode](https://github.com/HeyoCode)).

---

<div align="center">
  <sub>Crafted with precision by <a href="https://github.com/HeyoCode">@HeyoCode</a> · Открыт по лицензии PolyForm Noncommercial 1.0.0 · Поставьте ⭐ Star, если проект оказался полезен!</sub>
</div>
