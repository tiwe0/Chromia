# 多标签页上下文、Σ-Λ 拟人交互与统一 `iframe` 定位指南

> **语言**：[English](../../guides/INTERACTIONS_AND_IFRAMES.md) | 简体中文

Chromia 无需 Chromium 或 CDP 即可实现完整浏览器自动化：每个标签页在共享的 `SharedBrowserContext` 内独占一个 V8 OS 线程，交互动作通过原生 Sigma-Lognormal（Σ-Λ）运动学派发 `isTrusted === true` 事件，且 `iframe` 定位层将同源与跨域框架统一在单一 API 之下。

## 1. Tier B — 多标签页 `SharedBrowserContext`

每个 `InstanceHandle` / `Browser` 拥有一个 `SharedBrowserContext`，默认最多支持 `32` 个并发标签页（`DEFAULT_MAX_TABS = 32`，可通过 `max_tabs` 配置 `1..=64`）。每个标签页独占一个 64 MiB V8 OS 线程，单个标签页的重负载 JS 不会阻塞其他标签页；同时同一实例内的所有标签页共享：

- **网络栈**：隔离的 `HttpClient`（含 `HttpOnly` Cookie 的 `CookieJar`、BoringSSL 连接池与代理）、`NetworkInterceptor`、`BandwidthMeter`、C1 `SubresourceCache` 与 `DownloadInterceptor`。
- **存储与跨标签页通信**：实时同步并向同源标签页广播 `StorageEvent` 的 `localStorage`、共享 `IndexedDB`、`BroadcastChannel` 以及 `window.open()` / `window.opener` / `WindowProxy.postMessage()`。
- **统一状态持久化**：`export_state()` / `save_state()` / `import_state()` 原子化导出与恢复 Cookie、`localStorage` 和 `IndexedDB`。
- **无死锁锁序**：严格遵守全局单调锁序（`L1 tabs → L2 localStorage → L3 IndexedDB 映射 → L4 单源 IdbState`），绝不跨 `.await` 或 V8 执行持锁。

### 各接口多标签页操作对照

| 操作 | Rust（`InstanceManager`） | Python（`Browser` / `AsyncBrowser`） | Node.js（`Browser`） | REST / WS |
| --- | --- | --- | --- | --- |
| 新建标签页 | `create_tab(id, req)` | `new_tab(url, name=, activate=)` | `newTab({ url, name, activate })` | `POST .../tabs` · `tab.create` |
| 枚举/查看 | `list_tabs` / `tab_info` | `tabs()` / `tab(id).info()` | `tabs()` / `tab(id).info()` | `GET .../tabs[/{tab_id}]` · `tab.{list,info}` |
| 切换活跃页 | `activate_tab(id, tab_id)` | `activate_tab(tab_id)` / `tab.activate()` | `switchTab(tabId)` / `tab.activate()` | `POST .../tabs/{tab_id}/activate` · `tab.activate` |
| 关闭标签页 | `close_tab(id, tab_id)` | `close_tab(tab_id)` / `tab.close()` | `closeTab(tabId)` / `tab.close()` | `DELETE .../tabs/{tab_id}` · `tab.close` |

## 2. 原生 Σ-Λ 拟人交互

全部交互动作均在 Rust/V8 层原生执行，派发真实 `isTrusted === true` DOM 事件，天然兼容 React/Vue 受控输入框，并受 `V8ActionGuard`（单次动作 `10s` 监听超时保护）约束。所有 `timeout_ms` 参数范围均为 `1..=120_000` 毫秒。

| 动作 | 关键参数 | 原生行为与返回结构 |
| --- | --- | --- |
| `click` | `selector`、`button`（`left`\|`middle`\|`right`）、`click_count`（`1..=3`）、`humanize`（默认 `true`）、`timeout_ms` | 沿 Σ-Λ 曲线移动指针，派发受信任 pointer/mouse/click 事件并跟随链接/表单导航（`ClickResult`）。 |
| `type_text`（`type`） | `selector`、`text`（上限 `64 KiB`）、`clear`、`press_enter`、`humanize`、`wpm`、`timeout_ms` | 聚焦可编辑元素，512 字符以内逐字合成击键节奏，超出自动切换分块受信任 `InputEvent`，支持回车提交表单（`TypeResult`）。 |
| `scroll` | `selector?`（默认窗口）、`delta_x`、`delta_y`、`to_top`、`to_bottom`、`humanize` | 按惯性曲线分步派发 `wheel` 与 `scroll` 事件滚动视口或可滚动容器（`ScrollResult`）。 |
| `wait_for` | 至少指定 `selector`、`function`、`network_idle_ms`（`1..=30_000`）之一；`network_idle_max_inflight`、`timeout_ms`（默认 `15_000`） | 轮询等待 CSS 选择器、JS 断言或容忍 SSE 长连接的网络静默窗口（`WaitForResult`）。 |
| `hover` *（Wave I）* | `selector`、`humanize`、`timeout_ms` | 通过 Σ-Λ 轨迹移动指针，派发 `pointerover`/`pointerenter`/`mouseover`/`mouseenter`/`mousemove`，并更新实时 DOM/CSS `:hover` 状态（`ElementData.hovered`），直接展开 `:hover .menu` 下拉菜单（`HoverResult`）。 |
| `press` *（Wave I）* | `key`（DOM 键名、字面空格 `" "` 或组合键如 `"Control+A"` / `"Control+Shift+K"` / `"Meta+V"`）、`selector?`、`modifiers?`、`repeat`（`1..=20`）、`humanize`、`timeout_ms` | 派发受信任 `keydown`/`keypress`/`keyup` 并执行浏览器原生默认行为（如 `Control+A` 全选、`Enter` 提交表单、`Escape`、`Tab`）（`PressResult`）。 |
| `select_option` *（Wave I）* | `selector`，以及 `values`、`labels`、`indices` 至少其一（Python/Node 同时支持单数 `value`/`label`/`index`）、`timeout_ms` | 更新单选或 `<select multiple>` 选中项并派发受信任 `input` 与 `change` 事件（`SelectOptionResult`）。 |

在追求极速的确定性自动化测试中，可显式传入 `humanize: false` 跳过拟人化轨迹耗时。

## 3. Wave IV — 同源与跨域 `iframe` 统一操控

Chromia 底层同时运行两套 `iframe` 执行模型，并由同一套定位 API 透明抽象：

- **同源、`srcdoc`、`about:blank` 及任意深度嵌套框架**：在父页面 V8 Isolate 内通过 `iframe_realm::frame_bridge` 创建原生子 `v8::Context` Realm（零 `v8::Global` 强根、零 JS 全局残留）。
- **跨域框架**（协议、主机或端口不同）：在 `Page::children` 中托管独立的 `ChildIframe` V8 运行时。

### 枚举框架（`FrameInfo`）

`list_frames` / `frames()` 按文档深度优先前序（DFS pre-order）返回全部活跃 `<iframe>`，每项包含：
- `frame_id` — 确定性标识符（顶层为 `"frame-<node_id>"`，嵌套为 `"<parent>.<node_id>"`）
- `index` — 从 0 开始的文档顺序索引
- `name`、`id_attr`、`url`、`src`
- `same_origin` — 同源/`srcdoc`/`about:blank` 为 `true`，`ChildIframe` 跨域运行时为 `false`
- `parent_frame_id`、`element_count` 以及父视口 CSS 像素坐标 `rect: { x, y, width, height }`

### 定位目标框架（`FrameTarget`）

至少指定一项定位条件（多个条件采用 **AND** 语义组合；`selector` 与 `selector_chain` 互斥）：

| 字段 | 示例 | 说明 |
| --- | --- | --- |
| `frame_id`（`frameId`） | `"frame-12"` | `frames()` / `list_frames` 返回的确定性 ID。 |
| `name` | `"checkout"` | 匹配 `<iframe>` 的 HTML `name` 属性。 |
| `selector` | `"iframe#pay"` | 在父文档中匹配顶层 `<iframe>` 的 CSS 选择器。 |
| `selector_chain`（`selectorChain`） | `["iframe#outer", "iframe#inner"]` | 逐层穿透嵌套 `<iframe>` 的 CSS 选择器链（最多 `16` 层）。 |
| `url_substring`（`urlSubstring`） | `"/embed/card"` | 对实时 `location.href` 或 `src` 属性执行子串匹配。 |
| `index` | `0` | `frames()` 返回的 0 基文档顺序索引。 |

若无活跃 `iframe` 匹配，Chromia 返回 `HostError::FrameNotFound` → HTTP `404`（`code: "frame_not_found"`）、Python `FrameNotFoundError`、Node.js `ChromiaError`（`ERR_CHROMIA_FRAME_NOT_FOUND`）或 MCP `frame_not_found`。

### 框架内全量动作对等

全部 DOM、求值与交互操作均支持在目标 `iframe` 内直接执行：
- **支持动作**：`evaluate`、`eval_json`/`evalJson`、`query_text`/`queryText`、`queryHtml`（Node）、`click`、`type_text`/`type`、`scroll`、`wait_for`、`hover`、`press`、`select_option` 与 `set_input_files`。
- **Rust**：`mgr.list_frames(id)` 以及 `mgr.frame_*` / `mgr.tab_frame_*`（如 `frame_click(id, FrameTarget::by_name("pay"), ClickOptions::new("#ok"))`）。
- **Python**：`f = page.frame(name="pay")` → `f.hover(...)`、`f.eval_json(...)`、`f.set_input_files(...)`（异步为 `af = await page.frame(...)` 返回 `AsyncFrame`）。
- **Node.js**：`const f = page.frame({ selectorChain: ['iframe#a', 'iframe#b'] })` → `await f.click('#ok')`、`await f.evalJson(...)`。
- **REST 与 WebSocket**：`GET .../frames`、`GET .../tabs/{tab_id}/frames`、WS `page.frames` / `tab.frames`，且全部 10 组页面与标签页动作/求值/查询路由与 WS 方法均支持可选 `"frame": { ... }` 字段。
- **MCP**：`list_frames` 工具，以及在 `evaluate`、`click`、`type`、`scroll`、`wait_for`、`hover`、`press`、`select_option` 上支持可选 `frame` 参数。

## 相关文档

- [NETWORK_AND_FILES.md](NETWORK_AND_FILES.md) — Wave A/C1/II/III 网络捕获、缓存与文件传输
- [docs/openapi.yaml](../../openapi.yaml) 与 [docs/ws-schema.json](../../ws-schema.json) — REST 与 WebSocket 协议规范
- [getting-started-rust.md](../getting-started-rust.md) · [getting-started-python.md](../getting-started-python.md) · [getting-started-node.md](../getting-started-node.md)
