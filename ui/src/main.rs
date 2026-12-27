// SPDX-License-Identifier: GPL-2.0-or-later                      // 开源许可证声明
// WinHyperX Leptos UI（CSR / WASM）：仅与本地 Axum 服务通信，固定 400px 深色卡片风格。 // 页面：概述 / 电源与音频 / 均衡器 / 设置

use leptos::*;                                                      // Leptos 响应式与 view! 宏
use hyperx_api_types::{ApiResult, AudioModeRequest, Empty, EqDto, HeadsetRequest, SettingsDto, StatusDto}; // 共享 DTO
use wasm_bindgen::JsCast;                                           // JsValue 类型转换
use wasm_bindgen_futures::spawn_local;                              // WASM 异步任务
use web_sys::RequestInit;                                           // Fetch 请求选项

/// 将 JS 异常转为简短可读文案，避免把 WASM 堆栈直接弹给用户。                 // 与 WinRazer 前端一致
fn js_err(e: &wasm_bindgen::JsValue) -> String {                    // 错误格式化
    if let Some(s) = e.as_string() { return s; }                    // 字符串直接返回
    if let Ok(msg) = js_sys::Reflect::get(e, &wasm_bindgen::JsValue::from_str("message")) { // 取 message 字段
        if let Some(s) = msg.as_string() { return s; }              // 返回消息
    }                                                               // 判断结束
    "网络请求失败".to_string()                                       // 兜底文案
}                                                                   // js_err 结束

/// 底层 HTTP 文本请求：统一拼接绝对路径、设置 JSON 头并返回响应文本。         // 供 api_get / api_call 共用
async fn fetch_text(                                                // 请求函数
    path: &str,                                                     // 相对路径
    method: &str,                                                   // HTTP 方法
    body: Option<&str>,                                             // 可选 JSON 请求体
) -> Result<String, String> {                                        // 返回响应文本或错误
    let init = RequestInit::new();                                  // 请求选项
    init.set_method(method);                                        // 设置方法
    let headers = web_sys::Headers::new().map_err(|e| js_err(&e))?; // 构造请求头（GET 也带）
    headers.set("Cache-Control", "no-store").map_err(|e| js_err(&e))?; // 禁止 WebView2 缓存轮询响应
    if let Some(b) = body {                                         // 有请求体
        init.set_body(&wasm_bindgen::JsValue::from_str(b));         // 写入 JSON 文本
        headers.set("Content-Type", "application/json").map_err(|e| js_err(&e))?; // 声明 JSON
    }                                                               // 判断结束
    init.set_headers(&headers.into());                              // 绑定全部请求头
    let url = format!("/{}", path.strip_prefix('/').unwrap_or(path)); // 归一化路径（相对当前端口根）
    let req = web_sys::Request::new_with_str_and_init(&url, &init)  // 构造 Request
        .map_err(|e| js_err(&e))?;                                  // 错误转换
    let resp_val = wasm_bindgen_futures::JsFuture::from(            // 发起 fetch
        web_sys::window().unwrap().fetch_with_request(&req),        // 浏览器 fetch
    ).await.map_err(|e| js_err(&e))?;                               // 等待响应
    let resp: web_sys::Response = resp_val.dyn_into().map_err(|_| "无效响应".to_string())?; // 类型转换
    let text_js = wasm_bindgen_futures::JsFuture::from(             // 读取响应文本
        resp.text().map_err(|e| js_err(&e))?,                       // text()
    ).await.map_err(|e| js_err(&e))?;                               // 等待
    text_js.as_string().ok_or_else(|| "非 UTF-8 响应".to_string())  // 转 String
}                                                                   // fetch_text 结束

/// 读取接口调用：GET /api/status、/api/settings、/api/eq 返回裸 DTO（无包装体）。 // 与服务端响应格式严格一致
async fn api_get<T: serde::de::DeserializeOwned>(path: &str) -> Result<T, String> { // 泛型读取
    let text = fetch_text(path, "GET", None).await?;                // 发起 GET
    serde_json::from_str(&text).map_err(|e| format!("解析失败: {e}")) // 直接反序列化裸 DTO
}                                                                   // api_get 结束

/// 写入接口调用：自动解包 ApiResult<T>，把 error 转为 Err(String)。          // 所有写接口均返回包装体
async fn api_call<T: serde::de::DeserializeOwned>(                  // 泛型请求
    path: &str,                                                     // 相对路径
    method: &str,                                                   // HTTP 方法
    body: Option<&str>,                                             // 可选 JSON 请求体
) -> Result<T, String> {                                            // 返回业务数据或错误
    let text = fetch_text(path, method, body).await?;               // 发起请求取回文本
    let wrapper: ApiResult<T> = serde_json::from_str(&text).map_err(|e| format!("解析失败: {e}"))?; // 反序列化包装体
    if wrapper.ok {                                                 // 成功分支
        wrapper.data.ok_or_else(|| "响应缺少数据".to_string())       // 取出 data
    } else {                                                        // 失败分支
        Err(wrapper.error.unwrap_or_else(|| "未知错误".to_string())) // 返回服务端错误
    }                                                               // 判断结束
}                                                                   // api_call 结束

/// 卡片容器：与 WinRazer 400px 深色卡片完全一致的标题栏。                     // title/hint 为静态文案
#[component]                                                        // Leptos 组件属性
fn Card(title: &'static str, hint: &'static str, children: Children) -> impl IntoView { // 组件函数
    view! {                                                         // 视图
        <section class="card">                                      // 卡片根元素
            <h2>{title} <span class="hint">{hint}</span></h2>       // 标题与英文副标题
            {children()}                                            // 子内容
        </section>                                                  // 卡片结束
    }                                                               // 视图结束
}                                                                   // Card 结束

/// 状态键值对组件。                                                     // 用于在概述/电源页展示耳机状态
fn state_row(k: &'static str, v: String, on: bool) -> impl IntoView { // 组件函数
    view! {                                                         // 视图
        <div class="hx-status-item">                                // 状态格子
            <div class="k">{k}</div>                                // 标签
            <div class="v" class:on=move || on>{v}</div>            // 值（开启时高亮）
        </div>                                                      // 格子结束
    }                                                               // 视图结束
}                                                                   // state_row 结束

/// 按电量与充电态选择雷云同款电量 SVG 图标。                                 // 每 10% 一档，充电时用充电动画图标
fn battery_icon(pct: u8, charging: bool) -> String {                 // 图标路径
    if charging {                                                   // 充电中
        return if pct >= 100 { "/battery_charging_100.svg" } else { "/battery_charging.svg" }.to_string(); // 满电区分
    }                                                               // 判断结束
    let step = (pct / 10) * 10;                                     // 向下取整到 10 的倍数
    format!("/battery_{step}.svg")                                  // 对应档位图标
}                                                                   // battery_icon 结束

/// 根据 10 段增益生成 SVG 频响曲线折线点串。                                 // 对数频率映射，Y 轴 -12..+12 dB
fn eq_curve_points(gains: &[f32]) -> String {                        // 曲线生成
    const FREQS: [f64; 10] = [31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0]; // 频段
    let min_l = 31.0f64.ln();                                       // 对数最小频率
    let max_l = 16000.0f64.ln();                                    // 对数最大频率
    let mut pts = Vec::new();                                       // 坐标集合
    for (i, &gain) in gains.iter().enumerate() {                    // 逐段计算
        let x = 8.0 + (FREQS[i].ln() - min_l) / (max_l - min_l) * 344.0; // 对数 X 坐标
        let y = 55.0 - (gain as f64 / 12.0) * 42.0;                 // Y 坐标（0dB 居中）
        pts.push(format!("{x:.1},{y:.1}"));                         // 追加点
    }                                                               // 循环结束
    pts.join(" ")                                                   // 返回 polyline points
}                                                                   // eq_curve_points 结束

/// 预设名称列表（与服务端 eq.rs 保持一致）。                                  // 供 UI 渲染芯片按钮
const PRESETS: [&str; 5] = ["平直", "低音增强", "人声清晰", "竞技定位", "Harman 校正"]; // 预设表

#[component]                                                        // Leptos 主组件
fn App() -> impl IntoView {                                         // 组件函数
    let (tab, set_tab) = create_signal(0usize);                     // 当前标签页 0..3
    let (status, set_status) = create_signal(None::<StatusDto>);    // 耳机状态
    let (settings, set_settings) = create_signal(None::<SettingsDto>); // 全局设置
    let (eq, set_eq) = create_signal(None::<EqDto>);                // 均衡器设置
    let (toast, set_toast) = create_signal(String::new());          // 顶部操作提示
    let (low_batt, set_low_batt) = create_signal(20u8);             // 低电量提醒拖动条值
    let (eq_gains, set_eq_gains) = create_signal(vec![0.0f32; 10]); // 10 段增益
    let (eq_enabled, set_eq_enabled) = create_signal(false);        // EQ 开关
    let (dts_enabled, set_dts_enabled) = create_signal(false);      // DTS Headphone:X 开关
    let (eq_preset, set_eq_preset) = create_signal("平直".to_string()); // 当前预设名

    // 统一提示：写入 toast 并在 3 秒后清空。                              // 不阻塞 UI
    let notify = move |msg: String| {                               // 闭包
        set_toast.set(msg.clone());                                 // 显示消息
        let clear = set_toast;                                      // 捕获写句柄
        spawn_local(async move {                                    // 异步延时清除
            wasm_bindgen_futures::JsFuture::from(js_sys::Promise::new(&mut |resolve, _| { // 用 setTimeout 等效等待
                let _ = web_sys::window().unwrap().set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, 3000); // 3 秒
            })).await.ok();                                         // 等待
            clear.set(String::new());                               // 清空提示
        });                                                         // 任务结束
    };                                                              // notify 结束

    // 拉取一次全部后端状态并同步表单信号。                                  // 首次加载与刷新共用
    let load_all = move || {                                        // 闭包
        let st = set_status; let se = set_settings; let e = set_eq; // 捕获写句柄
        let lb = set_low_batt; let eg = set_eq_gains;               // 表单写句柄
        let ee = set_eq_enabled; let de = set_dts_enabled; let pr = set_eq_preset; // 更多句柄
        spawn_local(async move {                                    // 异步加载
            if let Ok(v) = api_get::<StatusDto>("api/status").await { st.set(Some(v)); } // 状态（裸 DTO）
            if let Ok(v) = api_get::<SettingsDto>("api/settings").await { // 设置（裸 DTO）
                lb.set(v.low_battery_alert_percent);                // 同步低电量滑块
                se.set(Some(v));                                    // 保存设置
            }                                                       // 判断结束
            if let Ok(v) = api_get::<EqDto>("api/eq").await { // EQ/DTS（裸 DTO）
                eg.set(v.gains_db.clone());                         // 同步 10 段增益
                ee.set(v.enabled);                                  // 同步 EQ 开关
                de.set(v.dts_enabled);                              // 同步 DTS 开关
                pr.set(v.preset.clone());                           // 同步预设
                e.set(Some(v));                                     // 保存 EQ 状态
            }                                                       // 判断结束
        });                                                         // 任务结束
    };                                                              // load_all 结束

    load_all();                                                     // 首屏立即加载

    // 自动刷新：每 2 秒轮询（与后端 HID 刷新节奏一致），并在窗口获焦/页面重新可见时立即同步。
    // 序号保证旧响应不会覆盖新响应；仅轻量 GET /api/status，不触发额外 HID 读取。
    static POLL_SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0); // 轮询序号
    let poll = set_status;                                          // 捕获状态写句柄
    let poll_cb = wasm_bindgen::closure::Closure::wrap(Box::new(move || { // 定时器与焦点事件共用回调
        let my = POLL_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1; // 递增序号
        let s = poll;                                               // 复制写句柄
        spawn_local(async move {                                    // 异步请求
            if let Ok(v) = api_get::<StatusDto>("api/status").await { // 读取最新快照
                if my == POLL_SEQ.load(std::sync::atomic::Ordering::Relaxed) { // 丢弃乱序旧响应
                    s.set(Some(v));                                 // 更新状态（裸 DTO）
                }                                                   // 判断结束
            }                                                       // 判断结束
        });                                                         // 任务结束
    }) as Box<dyn FnMut()>);                                        // 闭包类型擦除
    if let Some(win) = web_sys::window() {                          // 取得 window
        let _ = win.set_interval_with_callback_and_timeout_and_arguments_0(poll_cb.as_ref().unchecked_ref(), 2000); // 2 秒轮询
        let _ = win.add_event_listener_with_callback("focus", poll_cb.as_ref().unchecked_ref()); // 窗口获焦立即同步
        if let Some(doc) = win.document() {                         // 取得 document
            let _ = doc.add_event_listener_with_callback("visibilitychange", poll_cb.as_ref().unchecked_ref()); // 恢复可见立即同步
        }                                                           // 判断结束
    }                                                               // 判断结束
    poll_cb.forget();                                               // 页面生命周期内保持回调存活

    // 保存全局设置并弹出结果提示。                                         // 供低电量滑块、开机启动、后台启动调用
    let save_settings = move |dto: SettingsDto, ok_msg: &'static str| { // 闭包
        let body = serde_json::to_string(&dto).unwrap_or_default(); // 序列化
        let n = notify;                                             // 提示函数
        let se = set_settings;                                      // 状态写句柄
        spawn_local(async move {                                    // 异步保存
            match api_call::<Empty>("api/settings", "PUT", Some(&body)).await { // PUT
                Ok(_) => { se.set(Some(dto)); n(ok_msg.to_string()); } // 成功
                Err(e) => n(format!("保存失败：{e}")),               // 失败提示
            }                                                       // 匹配结束
        });                                                         // 任务结束
    };                                                              // save_settings 结束

    // 写入耳机端设置并刷新状态。                                           // 定时器/侧音/语音提示共用
    let send_headset = move |req: HeadsetRequest, ok_msg: &'static str| { // 闭包
        let body = serde_json::to_string(&req).unwrap_or_default(); // 序列化
        let n = notify;                                             // 提示函数
        let st = set_status;                                        // 状态写句柄
        spawn_local(async move {                                    // 异步写入
            match api_call::<StatusDto>("api/headset", "POST", Some(&body)).await { // POST
                Ok(v) => { st.set(Some(v)); n(ok_msg.to_string()); } // 成功更新状态
                Err(e) => n(format!("写入耳机失败：{e}")),            // 失败提示
            }                                                       // 匹配结束
        });                                                         // 任务结束
    };                                                              // send_headset 结束

    // 保存 EQ 与 DTS 设置（直写 DTS APO4 注册表，与 NGENUITY 实时同步）。        // 拖动条松开、预设或开关点击时调用
    let save_eq = move |enabled: bool, gains: Vec<f32>, preset: String, dts: bool| { // 闭包
        let dto = EqDto {                                           // 构造 DTO
            enabled,                                                // EQ 开关
            preamp_db: -6.0,                                        // 兼容字段（DTS APO 不使用）
            gains_db: gains,                                        // 10 段增益
            preset,                                                 // 预设名
            dts_enabled: dts,                                       // DTS Headphone:X 开关
            dts_available: false,                                   // 只读字段由服务端回填
            dts_authorized: false,                                  // 只读字段由服务端回填
            operating_mode: String::new(),                          // 只读字段由服务端回填
            standalone: false,                                      // 只读字段由服务端回填
        };                                                          // 构造结束
        let body = serde_json::to_string(&dto).unwrap_or_default(); // 序列化
        let n = notify;                                             // 提示
        let e = set_eq;                                             // EQ 状态写句柄
        spawn_local(async move {                                    // 异步保存
            match api_call::<EqDto>("api/eq", "PUT", Some(&body)).await { // PUT
                Ok(v) => {                                          // 成功
                    let msg = if v.standalone { "独立模式：EQ 参数已保存到本地" } else { "DTS 音频设置已生效" }; // 模式文案
                    e.set(Some(v)); n(msg.to_string());             // 更新并提示
                }                                                   // 成功结束
                Err(err) => n(format!("应用音频设置失败：{err}")),    // 失败
            }                                                       // 匹配结束
        });                                                         // 任务结束
    };                                                              // save_eq 结束

    // 切换音频后端模式（独立模式不依赖 NGENUITY / DTS APO4 驱动）。           // 立即持久化并刷新 EQ 状态
    let save_audio_mode = move |standalone: bool| {                 // 切换闭包
        let body = serde_json::to_string(&AudioModeRequest { standalone }).unwrap_or_default(); // 序列化
        let n = notify;                                             // 提示函数
        let e = set_eq;                                             // EQ 状态写句柄
        let ee = set_eq_enabled; let de = set_dts_enabled; let eg = set_eq_gains; let pr = set_eq_preset; // 表单句柄
        spawn_local(async move {                                    // 异步请求
            match api_call::<EqDto>("api/audio-mode", "POST", Some(&body)).await { // 切换模式
                Ok(v) => {                                          // 成功
                    eg.set(v.gains_db.clone()); ee.set(v.enabled); de.set(v.dts_enabled); pr.set(v.preset.clone()); // 同步表单
                    e.set(Some(v));                                 // 保存模式状态
                    n(if standalone { "已切换独立模式（无需 NGENUITY 驱动）".into() } else { "已切换 NGENUITY DTS 模式".into() }); // 提示
                }                                                   // 成功结束
                Err(err) => n(format!("切换运行模式失败：{err}")),   // 失败
            }                                                       // 匹配结束
        });                                                         // 任务结束
    };                                                              // save_audio_mode 结束

    view! {                                                         // 主视图开始
        <div class="app">                                           // 400px 固定主容器
            <header class="header">                                 // 顶部品牌栏
                <div class="logo">"HX"</div>                        // HyperX 红底标志
                <div>                                               // 标题块
                    <h1>"WinHyperX"</h1>                            // 应用名
                    <div class="sub">"Cloud Alpha Wireless · 本地控制台"</div> // 副标题
                </div>                                              // 标题块结束
                <div class="spacer"></div>                          // 弹性占位
                {move || {                                          // 连接状态徽章
                    let st = status.get();                          // 读取状态
                    let connected = st.as_ref().map(|s| s.connected).unwrap_or(false); // 是否连接
                    let sim = st.as_ref().map(|s| s.simulated).unwrap_or(false); // 是否模拟
                    view! {                                         // 视图
                        <span class="badge" class:live=move || connected && !sim class:sim=move || sim> // 徽章
                            {if sim { "模拟设备" } else if connected { "设备已连接" } else { "等待耳机开机" }} // 文案
                        </span>                                     // 徽章结束
                    }                                               // 视图结束
                }}                                                  // 徽章结束
            </header>                                               // 头部结束

            <Show when=move || !toast.get().is_empty() fallback=|| ()> // 有提示才渲染
                <div class="notice" style="margin:0 0 14px; color:var(--text);">{move || toast.get()}</div> // 提示条
            </Show>

            <nav class="tabs">                                      // 四个标签页
                <button class="tab" class:active=move || tab.get() == 0 on:click=move |_| set_tab.set(0)>"概述"</button> // 概述
                <button class="tab" class:active=move || tab.get() == 1 on:click=move |_| set_tab.set(1)>"电源与音频"</button> // 电源与音频
                <button class="tab" class:active=move || tab.get() == 2 on:click=move |_| set_tab.set(2)>"均衡器"</button> // 均衡器
                <button class="tab" class:active=move || tab.get() == 3 on:click=move |_| set_tab.set(3)>"设置"</button> // 设置
            </nav>                                                  // 标签结束

            {move || view! {                                        // 按标签渲染内容
                <Show when=move || tab.get() == 0 fallback=|| ()>   // 概述页
                    <Card title="设备概览" hint="Overview">          // 概览卡片
                        <div class="hx-hero">                       // 官方耳机图区
                            <img src="/headset.png" alt="HyperX Cloud Alpha Wireless" /> // 官网提取透明图
                            <div class="hx-model">{move || status.get().map(|s| s.model).unwrap_or_else(|| "HyperX Cloud Alpha Wireless".into())}</div> // 型号
                            <div class="hx-sub">"2.4 GHz 无线 · 50mm 双音腔驱动 · DTS Headphone:X"</div> // 规格摘要
                        </div>                                      // 耳机图区结束
                        {move || {                                  // 电量主卡片
                            let st = status.get().unwrap_or_default(); // 状态（默认 0）
                            let pct = st.battery_percent;           // 电量
                            let charging = st.charging;             // 充电态
                            let hours = (pct as f32 * 3.0).round() as u32; // 按 300h@50% 粗估剩余续航
                            let icon = battery_icon(pct, charging); // 图标路径
                            view! {                                 // 视图
                                <div class="hx-battery">            // 电量行
                                    <img src=icon alt="battery" />  // 雷云同款电量图标
                                    <div>                           // 数字与说明
                                        <div class="hx-battery-pct">{format!("{pct}%")}</div> // 百分比
                                        <div class="hx-battery-meta">
                                            {if charging { "正在充电 · 约 4.5 小时充满".to_string() } else { format!("预计剩余约 {} 小时（50% 音量）", hours) }} // 状态说明
                                        </div>                      // 说明结束
                                    </div>                          // 数字结束
                                </div>                              // 电量行结束
                            }                                       // 视图结束
                        }}                                          // 电量卡片结束
                        {move || {                                  // 状态四宫格
                            let st = status.get().unwrap_or_default(); // 状态
                            view! {                                 // 视图
                                <div class="hx-status-grid">        // 网格
                                    {state_row("耳机连接", if st.connected { "已连接".into() } else { "未连接".into() }, st.connected)} // 连接
                                    {state_row("充电状态", if st.charging { "充电中".into() } else { "电池供电".into() }, st.charging)} // 充电
                                    {state_row("自动关机", format!("{} 分钟", st.sleep_timer), st.sleep_timer > 0)} // 定时器
                                    {state_row("语音提示", if st.voice_prompts { "开启".into() } else { "关闭".into() }, st.voice_prompts)} // 语音
                                </div>                              // 网格结束
                            }                                       // 视图结束
                        }}                                          // 四宫格结束
                    </Card>                                         // 概览卡片结束
                    <Card title="快捷操作" hint="Quick">             // 快捷操作卡片
                        <div class="row">                           // 按钮行
                            <button class="btn" on:click=move |_| { // 刷新按钮：主动读一次真机
                                let f = load_all;                   // 复制加载闭包（Copy）
                                spawn_local(async move {            // 异步发起真机刷新
                                    let _ = api_call::<StatusDto>("api/refresh", "POST", None).await; // 批量管道化读 HID（~200ms）
                                    f();                            // 刷新完成后同步全部界面数据
                                });                                 // 异步任务结束
                            }>"刷新设备"</button>                    // 刷新按钮结束
                            <button class="btn" on:click=move |_| set_tab.set(2)>"调整均衡器"</button> // 跳 EQ
                        </div>                                      // 按钮行结束
                    </Card>                                         // 快捷卡片结束
                </Show>                                             // 概述分支结束
                <Show when=move || tab.get() == 1 fallback=|| ()>   // 电源与音频页
                    <Card title="自动关机定时器" hint="Sleep Timer"> // 定时器卡片
                        <label class="field">"无操作后自动关机"</label> // 标签
                        <div class="seg-row">                       // 分段按钮
                            {[0u8, 10, 20, 30].into_iter().map(|m| { // 四个选项
                                let active = move || status.get().map(|s| s.sleep_timer == m).unwrap_or(false); // 是否选中
                                view! {                             // 按钮
                                    <button class="chip" class:active=active on:click=move |_| { // 点击写入
                                        let f = send_headset;       // 复制闭包
                                        f(HeadsetRequest { sleep_timer: Some(m), sidetone: None, voice_prompts: None }, "自动关机定时器已更新"); // 写入
                                    }>{if m == 0 { "关闭".to_string() } else { format!("{m} 分") }}</button> // 文案
                                }                                   // 按钮结束
                            }).collect_view()}                      // 收集按钮
                        </div>                                      // 分段结束
                        <div class="sub" style="margin-top:10px;">"定时器数据保存在耳机固件中，断电重启后仍生效。"</div> // 说明
                    </Card>                                         // 定时器卡片结束
                    <Card title="麦克风与提示" hint="Audio">         // 麦克风卡片
                        {move || {                                  // 侧音行
                            let on = status.get().map(|s| s.sidetone).unwrap_or(false); // 当前开关
                            let f = send_headset;                   // 写入函数
                            view! {                                 // 视图
                                <div class="row" style="align-items:center; justify-content:space-between; margin-bottom:14px;"> // 行
                                    <div>                           // 文案
                                        <div style="font-size:13px; font-weight:600;">"麦克风监听（侧音）"</div> // 标题
                                        <div class="sub">"耳机固件仅支持开关，音量请通过Windows音量控制"</div> // 说明
                                    </div>                          // 文案结束
                                    <button class="switch" class:on=move || on on:click=move |_| { // 开关
                                        f(HeadsetRequest { sleep_timer: None, sidetone: Some(!on), voice_prompts: None }, "麦克风监听已更新"); // 切换
                                    }></button>                     // 开关结束
                                </div>                              // 行结束
                            }                                       // 视图结束
                        }}                                          // 侧音结束
                        {move || {                                  // 语音提示行
                            let on = status.get().map(|s| s.voice_prompts).unwrap_or(true); // 当前开关
                            let f = send_headset;                   // 写入函数
                            view! {                                 // 视图
                                <div class="row" style="align-items:center; justify-content:space-between;"> // 行
                                    <div>                           // 文案
                                        <div style="font-size:13px; font-weight:600;">"语音提示"</div> // 标题
                                        <div class="sub">"开机、电量与静音等状态的语音播报"</div> // 说明
                                    </div>                          // 文案结束
                                    <button class="switch" class:on=move || on on:click=move |_| { // 开关
                                        f(HeadsetRequest { sleep_timer: None, sidetone: None, voice_prompts: Some(!on) }, "语音提示已更新"); // 切换
                                    }></button>                     // 开关结束
                                </div>                              // 行结束
                            }                                       // 视图结束
                        }}                                          // 语音提示结束
                    </Card>                                         // 麦克风卡片结束
                </Show>                                             // 电源与音频结束
                <Show when=move || tab.get() == 2 fallback=|| ()>   // 音频与均衡器页
                    <Card title="DTS Headphone:X 与 10 段均衡器" hint="Audio"> // 音频卡片
                        {move || {                                  // 音频后端模式切换
                            let standalone = eq.get().map(|v| v.standalone).unwrap_or(false); // 当前是否独立模式
                            let f = save_audio_mode;                // 切换函数
                            view! {                                 // 视图
                                <div class="row" style="align-items:center; justify-content:space-between; margin-bottom:12px;"> // 模式行
                                    <div>                           // 文案
                                        <div style="font-size:13px; font-weight:600;">"独立模式（无需 NGENUITY 驱动）"</div> // 标题
                                        <div class="sub">{if standalone { "仅 HID 硬件控制 + 本地 EQ 配置，不加载 DTS APO4" } else { "已接入 NGENUITY DTS APO4，系统级 EQ 与空间音效实时生效" }}</div> // 说明
                                    </div>                          // 文案结束
                                    <button class="switch" class:on=move || standalone on:click=move |_| f(!standalone)></button> // 切换按钮
                                </div>                              // 模式行结束
                            }                                       // 视图结束
                        }}                                          // 模式切换结束
                        <div class="row" style="align-items:center; justify-content:space-between; margin-bottom:10px;"> // DTS 开关行
                            <div>                                   // 文案块
                                <div style="font-size:13px; font-weight:600;">"DTS Headphone:X 空间音效"</div> // 标题
                                <div class="sub">{move || if eq.get().map(|v| v.standalone).unwrap_or(false) { "独立模式下不可用" } else { "与 NGENUITY 共用同一驱动，实时生效" }}</div> // 说明
                            </div>                                  // 文案结束
                            <button class="switch" class:on=move || dts_enabled.get() disabled=move || eq.get().map(|v| v.standalone).unwrap_or(true) on:click=move |_| { // 开关
                                let next = !dts_enabled.get();       // 取反
                                set_dts_enabled.set(next);           // 更新信号
                                let f = save_eq;                    // 复制保存函数
                                f(eq_enabled.get(), eq_gains.get(), eq_preset.get(), next); // 保存
                            }></button>                             // 开关结束
                        </div>                                      // DTS 开关行结束
                        <div class="row" style="align-items:center; justify-content:space-between; margin-bottom:12px;"> // EQ 开关行
                            <span style="font-size:13px; font-weight:600;">"启用 10 段均衡器"</span> // 标签
                            <button class="switch" class:on=move || eq_enabled.get() on:click=move |_| { // 开关
                                let next = !eq_enabled.get();       // 取反
                                set_eq_enabled.set(next);           // 更新信号
                                let f = save_eq;                    // 复制保存函数
                                f(next, eq_gains.get(), eq_preset.get(), dts_enabled.get()); // 保存
                            }></button>                             // 开关结束
                        </div>                                      // EQ 开关行结束
                        <div class="eq-presets">                    // 预设芯片
                            {PRESETS.iter().map(|name| {            // 遍历预设
                                let nm = *name;                     // 复制静态字符串
                                let active = move || eq_preset.get() == nm; // 是否选中
                                view! {                             // 预设按钮
                                    <button class="chip" class:active=active on:click=move |_| { // 点击
                                        let gains: Vec<f32> = match nm { // 预设增益（与服务端 eq.rs 一致）
                                            "低音增强" => vec![6.0, 5.0, 4.0, 2.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0], // 低音
                                            "人声清晰" => vec![-2.0, -1.0, 0.0, 2.0, 3.0, 4.0, 2.0, 0.0, -1.0, -1.0], // 人声
                                            "竞技定位" => vec![-2.0, -1.0, 0.0, 1.0, 1.0, 2.0, 3.0, 3.0, 2.0, 1.0], // 竞技
                                            "Harman 校正" => vec![4.0, 3.0, 2.0, 0.0, -1.0, -1.0, 0.0, 1.0, 2.0, 1.0], // Harman
                                            _ => vec![0.0; 10],     // 平直
                                        };                          // 匹配结束
                                        set_eq_gains.set(gains.clone()); // 同步滑块
                                        set_eq_preset.set(nm.to_string()); // 同步预设名
                                        let f = save_eq;            // 保存函数
                                        f(eq_enabled.get(), gains, nm.to_string(), dts_enabled.get()); // 写入 DTS APO
                                    }>{nm}</button>                 // 按钮文案
                                }                                   // 视图结束
                            }).collect_view()}                      // 预设结束
                        </div>                                      // 预设芯片结束
                        <svg class="eq-curve" viewBox="0 0 360 110" preserveAspectRatio="none"> // 频响曲线
                            <line x1="8" y1="55" x2="352" y2="55" stroke="#3a404c" stroke-width="1" stroke-dasharray="4 4" /> // 0dB 中线
                            <polyline points=move || eq_curve_points(&eq_gains.get()) fill="none" stroke="var(--green)" stroke-width="2.2" stroke-linejoin="round" /> // 曲线
                        </svg>                                      // 曲线结束
                        <div style="margin-top:12px;">              // 滑块列表
                            {[31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000].into_iter().enumerate().map(|(i, freq)| { // 10 段
                                view! {                             // 单段
                                    <div class="eq-row">            // 行
                                        <span class="freq">{if freq >= 1000 { format!("{}k", freq / 1000) } else { format!("{freq}") }}</span> // 频率标签
                                        <input type="range" min="-12" max="12" step="1" // 增益滑块（DTS GEQ 为整数 dB）
                                            prop:value=move || eq_gains.get().get(i).copied().unwrap_or(0.0).to_string() // 当前值
                                            on:input=move |ev| {    // 拖动中更新曲线
                                                let v = event_target_value(&ev).parse().unwrap_or(0.0); // 解析
                                                set_eq_gains.update(|g| { if let Some(slot) = g.get_mut(i) { *slot = v; } }); // 更新
                                                set_eq_preset.set("自定义".to_string()); // 标记为自定义
                                            }                       // on:input 结束
                                            on:change=move |_| {    // 松开时写入 DTS APO
                                                let f = save_eq;    // 保存函数
                                                f(eq_enabled.get(), eq_gains.get(), eq_preset.get(), dts_enabled.get()); // 保存
                                            }                       // on:change 结束
                                        />                          // 滑块结束
                                        <span class="gain">{move || format!("{:+.0}dB", eq_gains.get().get(i).copied().unwrap_or(0.0))}</span> // 数值
                                    </div>                          // 行结束
                                }                                   // 视图结束
                            }).collect_view()}                      // 10 段结束
                        </div>                                      // 滑块列表结束
                        {move || {                                  // DTS APO 状态与一次性授权
                            let e = eq.get();                       // 读取 EQ 状态
                            let standalone = e.as_ref().map(|v| v.standalone).unwrap_or(true); // 是否独立模式
                            let available = e.as_ref().map(|v| v.dts_available).unwrap_or(false); // 是否检测到 DTS APO
                            let authorized = e.as_ref().map(|v| v.dts_authorized).unwrap_or(false); // 是否已授权
                            let mode = e.as_ref().map(|v| v.operating_mode.clone()).unwrap_or_default(); // 当前模式
                            view! {                                 // 视图
                                <div class="notice">                // 提示区
                                    <strong>{if standalone { "独立模式：" } else { "DTS APO4 状态：" }}</strong> // 标题
                                    {if standalone {
                                        "不依赖 NGENUITY 驱动；电量、定时器、侧音、语音提示与低电量提醒全部正常，EQ 参数仅保存在本地配置，安装 NGENUITY DTS APO4 后可切回系统级 EQ".to_string()
                                    } else if authorized {
                                        format!("已授权 · 当前模式 {mode} · 调节即时生效")
                                    } else {
                                        "已检测到，需授权一次才能调节".to_string()
                                    }} // 状态文案
                                    <Show when=move || !standalone fallback=|| ()> // 仅 DTS 模式显示冲突提示
                                        <br/>                       // 换行
                                        "本页直接读写 NGENUITY 使用的 DTS APO4 参数，与 NGENUITY 双向同步；请勿再安装 Equalizer APO 等冲突软件。" // 说明
                                    </Show>                         // 条件结束
                                </div>                              // 提示结束
                                <Show when=move || available && !authorized fallback=|| ()> // 未授权时显示按钮
                                        <button class="btn primary" style="margin-top:10px;" on:click=move |_| { // 授权按钮
                                            let n = notify;         // 提示
                                            spawn_local(async move { // 异步请求
                                                match api_call::<Empty>("api/eq/configure", "POST", None).await { // 请求授权
                                                    Ok(_) => n("已请求管理员授权，确认后即可免提权调节 EQ 与 DTS".into()), // 成功
                                                    Err(err) => n(format!("授权失败：{err}")), // 失败
                                                }                   // 匹配结束
                                            });                     // 任务结束
                                        }>"授权音频控制（仅一次）"</button> // 按钮结束
                                </Show>                             // 条件结束
                            }                                       // 视图结束
                        }}                                          // DTS 状态结束
                    </Card>                                         // 音频卡片结束
                </Show>                                             // 音频页结束
                <Show when=move || tab.get() == 3 fallback=|| ()>   // 设置页
                    <Card title="低电量提醒" hint="Taskbar Alert">    // 低电量卡片
                        <div class="batt-alert-head">               // 标题与数值
                            <span class="k">"电量低于阈值时在任务栏弹出提醒"</span> // 说明
                            <strong>{move || { let v = low_batt.get(); if v == 0 { "已关闭".to_string() } else { format!("{v}%") } }}</strong> // 百分比
                        </div>                                      // 标题行结束
                        <input class="batt-alert-slider" type="range" min="0" max="100" step="1" // 百分比拖动条
                            prop:value=move || low_batt.get().to_string() // 当前值
                            on:input=move |ev| set_low_batt.set(event_target_value(&ev).parse().unwrap_or(20)) // 拖动实时显示
                            on:change=move |_| {                    // 松开即保存，无需点应用
                                let s = settings.get().unwrap_or(SettingsDto { // 兜底设置
                                    start_in_background: false, low_battery_alert_percent: 20, // 默认值
                                });                                 // 兜底结束
                                let dto = SettingsDto { low_battery_alert_percent: low_batt.get(), ..s }; // 更新阈值
                                let f = save_settings;              // 保存函数
                                f(dto, "低电量提醒阈值已保存");       // 执行保存
                            }                                       // 保存结束
                        />                                          // 拖动条结束
                        <div class="batt-alert-scale"><span>"0%（关闭）"</span><span>"50%"</span><span>"100%"</span></div> // 刻度
                        <div class="sub" style="margin-top:8px;">"0% 表示关闭提醒；每次低电量过程只弹一次，充电或回升后自动重新武装。"</div> // 说明
                    </Card>                                         // 低电量卡片结束
                    <Card title="运行行为" hint="Startup">           // 运行行为卡片
                        {move || {                                  // 后台运行开关
                            let on = settings.get().map(|s| s.start_in_background).unwrap_or(false); // 状态
                            let f = save_settings;                  // 保存函数
                            view! {                                 // 视图
                                <div class="row" style="align-items:center; justify-content:space-between;"> // 行
                                    <div>                           // 文案
                                        <div style="font-size:13px; font-weight:600;">"后台运行"</div> // 标题
                                        <div class="sub">"启动后仅在任务栏显示图标，双击打开主界面"</div> // 说明
                                    </div>                          // 文案结束
                                    <button class="switch" class:on=move || on on:click=move |_| { // 开关
                                        let s = settings.get().unwrap_or(SettingsDto { start_in_background: false, low_battery_alert_percent: 20 }); // 兜底
                                        f(SettingsDto { start_in_background: !on, ..s }, "后台运行设置已更新"); // 保存
                                    }></button>                     // 开关结束
                                </div>                              // 行结束
                            }                                       // 视图结束
                        }}                                          // 后台运行结束
                    </Card>                                         // 启动卡片结束
                    <Card title="关于与诊断" hint="System">           // 诊断卡片
                        <div class="sub">"协议：HyperX 0xFF43/0x0202 · Report ID 0x21 · 31B Interrupt"</div> // 协议摘要
                        <div class="sub" style="margin-top:6px;">"接收器：USB 03F0:098D（Cloud Alpha Wireless，不含 Alpha 2）"</div> // 硬件摘要
                        <div class="sub" style="margin-top:6px;">"配置：%APPDATA%\\HyperXAlpha\\config.json · DTS 模式 EQ 存于 DTS APO4，独立模式仅存本地"</div> // 配置路径
                        <div class="sub" style="margin-top:6px;">"开机启动统一由 WinHub 管理，本程序不写入 HKCU Run 自启项"</div> // 自启说明
                        <div class="sub" style="margin-top:6px;">"日志：%APPDATA%\\HyperXAlpha\\winhyperx.log"</div> // 日志路径
                    </Card>                                         // 诊断卡片结束
                </Show>                                             // 设置结束
            }}                                                      // 标签内容结束
        </div>                                                      // 主容器结束
    }                                                               // 主视图结束
}                                                                   // App 结束

fn main() {                                                         // WASM 入口
    console_error_panic_hook::set_once();                           // 将 panic 输出到浏览器控制台
    mount_to_body(|| view! { <App /> });                            // 挂载组件到 body
}                                                                   // main 结束
