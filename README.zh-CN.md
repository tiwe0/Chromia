<p align="center"><img src="assets/logo.png" alt="" width="88"></p>

<h1 align="center">Chromia</h1>

<p align="center">给 AI agent 用的浏览器引擎，用 Rust 编写。<br>照常运行真实网页里的 JavaScript，省掉的是只有人才会看的画面。</p>

<p align="center">
  <a href="https://github.com/tiwe0/Chromia/actions/workflows/ci.yml"><img src="https://github.com/tiwe0/Chromia/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  <a href="https://pypi.org/project/chromia/"><img src="https://img.shields.io/pypi/v/chromia?label=PyPI" alt="PyPI"></a>
  <a href="https://www.npmjs.com/package/chromia-browser"><img src="https://img.shields.io/npm/v/chromia-browser?label=npm" alt="npm"></a>
</p>

<p align="center"><a href="#开始使用">开始使用</a> · <a href="docs/zh-CN/README.md">文档</a> · <a href="docs/zh-CN/reference/performance.md">性能</a> · <a href="README.md">English</a></p>

Agent 打开网页、阅读、点击，然后等待模型。它从不看画面，所以 Chromia 也不画：没有图层，没有像素，也不为每个会话单开进程。网页应用需要的都保留：HTML、DOM、样式表、V8，以及 Chrome 在网络上的行为。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/benchmark-dark.svg">
    <img src="assets/benchmark-light.svg" width="830" alt="Chromia、Lightpanda、Obscura 与 Chrome 的条形图：50 个会话的内存、每个页面的 CPU 时间、300 个页面的耗时。">
  </picture>
</p>

内存与 CPU 时间测的是打开一个列出 200 件商品的 React 商店页面。在 Linux x64 上运行三次取中位数。[全部数据](docs/zh-CN/reference/performance.md)中也有 Mac 上的结果，以及 Chromia 更慢的地方。

## 开始使用

**在 Agent 中**作为 MCP 服务器使用。macOS、Linux 与 Windows 都有[现成的程序](https://github.com/tiwe0/Chromia/releases/latest)：

```bash
url=https://github.com/tiwe0/Chromia/releases/latest/download
curl -L $url/chromia-mcp-aarch64-apple-darwin.tar.gz | tar xz chromia-mcp
claude mcp add chromia -- "$PWD/chromia-mcp"
```

其他客户端的命令要写 `chromia-mcp` 的完整路径，不带参数。它提供 [16 个工具](crates/chromia_mcp/README.md)：打开网页、阅读、点击、输入、等待与提取数据。

**在 Python 中**，先运行 `pip install chromia`：

```python
from chromia import Browser

with Browser() as browser:
    page = browser.navigate("https://news.ycombinator.com")
    stories = page.extract(
        base_selector=".titleline > a",
        fields={
            "title": {},
            "link": {"kind": "attr", "attribute": "href"},
        },
    )
    print(stories["items"])
```

另有异步版本 `AsyncBrowser`。用过 Playwright 的话，可以看[对照表](python/README.md#playwright--chromia-cheatsheet)。

**在 Node.js 中**，先运行 `npm install chromia-browser`：

```js
import { Browser } from 'chromia-browser';

const browser = await Browser.launch();
const page = await browser.navigate('https://news.ycombinator.com');
const stories = await page.extract({
  baseSelector: '.titleline > a',
  fields: { title: {}, link: { kind: 'attr', attribute: 'href' } },
});
console.log(stories.items);
await browser.close();
```

**作为服务器**同时运行许多会话，提供 REST 与 WebSocket 接口：

```bash
url=https://github.com/tiwe0/Chromia/releases/latest/download
curl -L $url/chromia-manager-aarch64-apple-darwin.tar.gz | tar xz chromia-manager
./chromia-manager --max-instances 100
```

然后在另一个终端里：

```bash
api=localhost:8787/api/v1/instances
curl $api --json '{"instance_id": "demo", "preset": "chrome_160_macos"}'
curl $api/demo/navigate --json '{"url": "https://news.ycombinator.com"}'
```

不写 `preset` 时，会话会得到一个随机的身份，连同它的语言和时区。更多设置见[选项](crates/chromia_manager/README.md)。

**用 Playwright 或 Puppeteer**，像连接 Chrome 一样连接同一个服务器：

```js
import { chromium } from 'playwright-core';

const browser = await chromium.connectOverCDP('http://127.0.0.1:8787');
const page = await browser.newPage();
await page.goto('https://news.ycombinator.com');
console.log(await page.locator('.titleline > a').allTextContents());
await browser.close();
```

Puppeteer 的写法和协议覆盖的范围见[指南](docs/zh-CN/guides/cdp.md)。

**在 Rust 中**使用，见[指南](docs/zh-CN/getting-started/rust.md)。

## 能做什么

- **运行网页应用。** V8 与 Chrome 的各种接口、样式表、iframe、Worker、Shadow DOM 与自定义元素。测试把 3,600 多条答案逐条与 Chrome 对比，内容是 DOM、选择器、文字、导航、模块与计时器。
- **在网络上像真正的浏览器。** TLS 与 HTTP/2 握手仿照 Chrome 160、Firefox 135 或 Safari 18。网页能读到的浏览器信息以 Chrome 最为接近。
- **像人一样操作。** 鼠标轨迹、打字与滚动都有人的节奏，网页收到的是可信事件。
- **返回数据。** 一次调用取出列表与字段，或整页的可见文字。
- **会话互相隔离。** 每个会话有自己的 Cookie、存储、缓存、代理与身份。除缓存外，都可以存进 profile 以后再用。
- **掌握网络请求。** 捕获、拦截或替换请求，读取 WebSocket 消息与下载的文件。
- **有明确的上限。** 脚本若无休止地运行，或占满自己的 JavaScript 堆，只有它会被停掉，其他页面照常运行。

## 不能做什么

- 没有画面：不支持截图、PDF 与视频，标记中的图片也不会加载。
- 布局只是近似。普通块与 flex 会排版，grid、浮动、表格与行内元素不会，它们的位置是错的。
- 两条命令之间页面静止不动，计时器也停下。
- 所有会话在同一个进程里，进程本身没有沙箱。如果不信任客户要打开的网页，请给每个客户单独的容器。
- Playwright 与 Puppeteer 可以连接，但许多调用还不能用，例如 iframe、对话框与请求拦截。
- 还不是每个网站都能用。部分 Web API 缺失或与 Chrome 不同，遇到问题请[告诉我们](https://github.com/tiwe0/Chromia/issues)。
- 不包含验证码或人机验证的破解。[范围说明](SCOPE.md)写明了项目的用途。

## 构建

需要 Rust 1.91、C++ 编译器、CMake 与 libclang，在 Linux 上还需要 `libfontconfig1-dev` 与 `libfreetype6-dev`。

```bash
git clone https://github.com/tiwe0/Chromia && cd Chromia
cargo build --release
cargo test --workspace -- --test-threads=1
```

细节见[贡献指南](CONTRIBUTING.md)，代码结构见[架构](docs/zh-CN/architecture/overview.md)。

## 许可证

[AGPL-3.0-or-later](LICENSE)；不能遵守它的产品可以使用[商业许可](COMMERCIAL_LICENSE.md)。Chromia 起步于 Yury Fedoseev 的 [browser_oxide](https://github.com/yfedoseev/browser_oxide)，其 MIT 与 Apache-2.0 声明保存在 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。
