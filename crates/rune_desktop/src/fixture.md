## 渲染性能与架构对比

当前工作台需要同时处理 **Markdown 排版**、代码高亮、数学公式与流程图。例如质能方程 $E = mc^2$ 可直接嵌入正文，独立公式如下：

$$
\text{Speedup} = \frac{1}{(1 - p) + \frac{p}{s}}
$$

| 指标 | Tauri v2 + WebView2 | 原生 Rune (wgpu) |
| --- | ---: | ---: |
| 进程模型 | 多进程 Chromium | 单进程原生 GPU |
| 数学渲染 | KaTeX (DOM/字体) | RaTeX Wasm (按需) |
| 文本选区 | 浏览器 Selection | 原生选区 + 工具栏 |

```rust
pub fn measure_frame(items: usize, cached: bool) -> f64 {
    let base = if cached { 0.008 } else { 0.794 };
    base * (items as f64 / 2000.0).max(0.25)
}
```

```mermaid
flowchart LR
    A["AppServer (Rust)"] --> B["StreamHub"]
    B --> C["原生 GPU 视图"]
    B --> D["增量 Markdown"]
    C --> E["零 IPC 损耗"]
```

> 中文排版与跨块划词测试：选中这一段文字或跨过上面的表格与代码，用于验证批注浮层是否一致。
