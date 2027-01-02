# 多标签页上下文、Σ-Λ 拟人交互与统一 `iframe` 定位指南

> **语言**：[English](../../guides/interactions-and-iframes.md) | 简体中文

Chromia 无需 Chromium 或 CDP 即可实现完整浏览器自动化：每个标签页在共享的 `SharedBrowserContext` 内独占一个 V8 OS 线程，交互动作通过原生 Sigma-Lognormal（Σ-Λ）运动学派发 `isTrusted === true` 事件，且 `iframe` 定位层将同源与跨域框架统一在单一 API 之下。

## 1. 多标签页 `SharedBrowserContext`

每个 `InstanceHandle` / `Browser` 拥有一个 `SharedBrowserContext`，默认最多支持 `32` 个并发标签页（`DEFAULT_MAX_TABS = 32`，可通过 `max_tabs` 配置 `1..=64`）。每个标签页独占一个 64 MiB V8 OS 线程，单个标签页的重负载 JS 不会阻塞其他标签页；同时同一实例内的所有标签页共享：

- **网络栈**：隔离的 `HttpClient`（含 `HttpOnly` Cookie 的 `CookieJar`、BoringSSL 连接池与代理）、`NetworkInterceptor`、`BandwidthMeter`、单实例 `SubresourceCache` 与 `DownloadInterceptor`。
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
| `hover` | `selector`、`humanize`、`timeout_ms` | 通过 Σ-Λ 轨迹移动指针，派发 `pointerover`/`pointerenter`/`mouseover`/`mouseenter`/`mousemove`，并更新实时 DOM/CSS `:hover` 状态（`ElementData.hovered`），直接展开 `:hover .menu` 下拉菜单（`HoverResult`）。 |
| `press` | `key`（DOM 键名、字面空格 `" "` 或组合键如 `"Control+A"` / `"Control+Shift+K"` / `"Meta+V"`）、`selector?`、`modifiers?`、`repeat`（`1..=20`）、`humanize`、`timeout_ms` | 派发受信任 `keydown`/`keypress`/`keyup` 并执行浏览器原生默认行为（如 `Control+A` 全选、`Enter` 提交表单、`Escape`、`Tab`）（`PressResult`）。 |
| `select_option` | `selector`，以及 `values`、`labels`、`indices` 至少其一（Python/Node 同时支持单数 `value`/`label`/`index`）、`timeout_ms` | 更新单选或 `<select multiple>` 选中项并派发受信任 `input` 与 `change` 事件（`SelectOptionResult`）。 |

在追求极速的确定性自动化测试中，可显式传入 `humanize: false` 跳过拟人化轨迹耗时。

## 3. 同源与跨域 `iframe` 统一操控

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

全部 DOM、结构化求值、批量提取、定位器与交互操作均支持在目标 `iframe` 内直接执行：
- **支持操作**：`evaluate`、`evaluate_json` / `eval_json` / `evalJson`、`extract`、`locator_*`（`count`、`inspect`、`text`、`get_attribute`、`bounding_box`、`is_visible`、`scroll_into_view`、`click`、`hover`、`type`、`press`、`select_option`、`wait_for`、`resolve_handle`）、`handle_*`、`query_text`/`queryText`、`queryHtml`（Node）、`click`、`type_text`/`type`、`scroll`、`wait_for`、`hover`、`press`、`select_option` 与 `set_input_files`。
- **Rust**：`mgr.list_frames(id)`、`mgr.frame_*` / `mgr.tab_frame_*`（如 `frame_click(id, FrameTarget::by_name("pay"), ClickOptions::new("#ok"))`）、`evaluate_json_in_frame`、`LocatorQuery::in_frame(...)` 以及 `ExtractSpec { frame: Some(...), .. }`。
- **Python**：`f = page.frame(name="pay")` → `f.eval_json(...)`、`f.locator("button.pay").click()`、`f.extract(...)`、`f.hover(...)`、`f.set_input_files(...)`（异步为 `af = await page.frame(...)` 返回 `AsyncFrame`）。
- **Node.js**：`const f = page.frame({ selectorChain: ['iframe#a', 'iframe#b'] })` → `await f.evalJson(...)`、`await f.locator('button.pay').click()`、`await f.extract(...)`。
- **REST 与 WebSocket**：`GET .../frames`、`GET .../tabs/{tab_id}/frames`、WS `page.frames` / `tab.frames`，且页面、标签页、`evaluate_json`、`extract`、`locator/*` 与 `handle/*` 路由和 WS 方法均支持可选 `"frame": { ... }` 字段。
- **MCP**：`list_frames` 工具，以及在 `evaluate`、`evaluate_json`、`extract`、`locator_query`、`locator_action`、`click`、`type`、`scroll`、`wait_for`、`hover`、`press`、`select_option` 上支持可选 `frame` 参数。

## 4. 原生 V8 `evaluate_json`

`Page::evaluate_json_with_options()` 与 `Page::evaluate_json_in_frame()` 直接在 V8 C++ 层调用 `v8::json::stringify` 序列化脚本结果，**零** JS IIFE 字符串包装、**零** `globalThis` 非标准属性：

- **防篡改**：完全绕过页面侧对 `window.JSON.stringify` 的猴子补丁或反爬 getter 陷阱。
- **一致语义**：顶层 `undefined`、函数与 Symbol 映射为 JSON `null`（Python 为 `None`、JS 为 `null`）；`BigInt`、循环引用或脚本抛出异常则返回类型化错误。对象字面量请使用括号包裹（如 `"({ title: document.title })"`）。
- **异步与跨帧对等**：支持 `await_promise` 与 `timeout_ms`（`V8DeadlineWatcher` / `evaluate_timeout`），并原生支持主文档及同源/跨域 `<iframe>`。Python 的 `eval_json` 与 Node.js 的 `evalJson` 均直接路由到原生 `evaluate_json`。

## 5. Playwright 风格无状态 `Locator` 与防 ABA `ElementHandle`

### 无状态 `Locator`（`LocatorQuery`）

`Locator` 是不可变、可链式组合的查询描述符（最多 `16` 步），每次调用都在实时 DOM/CSSOM 上原生重解析（零 JS `eval`）：

- **链式作用域与过滤**：`.locator(sub)` 在上级每个匹配元素内部向下限定作用域；`.nth(i)` 支持负下标（`-1` 表示最后一个，提供 `.first` / `.last`）；`.filter(has_text=..., visible_only=True)` 按可见文本与计算样式可见性过滤（综合 `display`、`visibility`、`opacity`、`hidden`、跨 `ShadowRoot.host` 祖先链与正面积包围盒）。
- **严格模式（`strict`）**：开启 `.strict(True)` 后强制单元素匹配语义；命中超过 1 个元素时返回 `LocatorError::StrictModeViolation` → HTTP `409`（`strict_mode_violation`）、Python `StrictModeError`、Node.js `ERR_CHROMIA_STRICT_MODE_VIOLATION` 或 MCP `strict_mode_violation`。
- **检查与原生 Σ-Λ 交互**：
  - 读取/检视：`count`、`inspect`（`ElementInfo`：含 `tag_name`、`text`、`raw_text`、`html`、`outer_html`、`value`、`attributes`、`visible`、`attached`、`enabled`、`checked`、`bounding_box`）、`text`、`get_attribute`、`bounding_box`、`is_visible`、`scroll_into_view`。
  - 原生 Σ-Λ 动作：`click`、`hover`、`type_text`/`type`、`press`、`select_option` 以及 `wait_for(state="attached"|"detached"|"visible"|"hidden")`。

### 短生命周期防 ABA / 防导航陈旧的 `ElementHandle`

调用 `resolve_handle` / `element_handle()` / `elementHandle()` 可将单个已解析元素固定为短生命周期 `ElementHandle`（`{ id, node_id, doc_epoch, frame? }`），底层完全基于 V8 私有槽（`v8::Private` + 有界 `v8::Map`，零 `v8::Global`、零 JS 可见属性）：

- **4 项存活不变量校验**：同时核验文档纪元 `doc_epoch`（捕获导航、刷新与 DOM 替换）、缓存包装器一致性、防 ABA 句柄 ID 与标签名（捕获 DOM Arena `free_list` 节点复用）以及 `isConnected`。
- **支持操作**：`is_valid`（安全返回 `false` 而不抛错）、`inspect`、`scroll_into_view`、`click`、`hover`（Python/Node 另提供便捷方法 `text`、`get_attribute`、`bounding_box`、`is_visible`）。对已卸载、替换或跨导航失效的句柄执行操作将返回 `LocatorError::StaleElement` → HTTP `409`（`stale_element`）、Python `StaleElementError`、Node.js `ERR_CHROMIA_STALE_ELEMENT` 或 MCP `stale_element`。

## 6. 单次零 `eval` 批量结构化提取（`extract`）

`Page::extract(&ExtractSpec)` 在单次原生 Rust/V8 遍历中直接提取单对象或多卡片数组——**零** JS `eval`、**零**多轮选择器往返、**零**全局泄漏。元素、属性与可见文本直接读自文档本身：页面脚本既察觉不到，也无法代为作答。其余类型与脚本一样向元素本身取值：

- **顶层规格**：`base_selector?`（指定时在 `items` 中返回卡片对象数组；省略时以文档根为作用域返回单个对象）、`offset`（默认 `0`）、`limit?`、`frame?` 与 `fields`。
- **13 种 `ExtractFieldKind`**：`text`（默认，即人看到的文本，不含页面隐藏的部分）、`raw_text`、`html`、`outer_html`、`attr`（需指定 `attribute`）、`attrs`、`value`、`exists`、`count`、`visible`、`bounding_box`、`nested`（上下文嵌套子对象）以及 `list`（上下文嵌套对象数组）。标量类型同时支持 `all: true` 与 `limit`。
- **硬性安全上限**：执行前预先校验 `MAX_EXTRACT_DEPTH = 8`、`MAX_EXTRACT_FIELDS = 128` 与 `MAX_EXTRACT_ITEMS = 10,000`，并结合 `10 s` `V8ActionGuard` 截止时间与逐项 `HandleScope` 回收。返回 `{ items, matched_count, returned_count, truncated }`。

## 相关文档

- [guides/network-and-files.md](network-and-files.md) — HTTP/WebSocket 网络捕获、资源缓存与文件传输
- [docs/api/openapi.yaml](../../api/openapi.yaml) 与 [docs/api/ws-schema.json](../../api/ws-schema.json) — REST 与 WebSocket 协议规范
- [getting-started/rust.md](../getting-started/rust.md) · [getting-started/python.md](../getting-started/python.md) · [getting-started/node.md](../getting-started/node.md)
