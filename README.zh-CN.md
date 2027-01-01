# audiotail

[English](README.md) | [日本語](README.ja.md) | 简体中文

只录制你选中的 macOS 应用的声音，其他一概不录。audiotail 借助 Core Audio 的 process tap 捕获 Slack、Zoom、浏览器等任意应用的声音，既可以以原始 PCM 格式输出到 stdout 供其他程序读取，也可以保存为 WAV 或 FLAC 文件。加上 `--mic`，还能把麦克风的声音一并录进同一个录音里。

```sh
# 从列表中选择应用，然后开始录音
audiotail

# 录制 Zoom 通话（包括自己的声音），连续 15 分钟无声后自动停止
audiotail --app us.zoom.xos --mic --stop-after-silence 15 -o call.wav
```

需要 macOS 14.2（Sonoma）或更高版本。

## 安装

```sh
brew install malleroid/tap/audiotail
```

在 macOS 15 及更高版本上，Homebrew 会直接安装预编译的 bottle；在 macOS 14 上，则会用 Rust 从源码编译。

也可以用 Cargo 从 crates.io 安装：

```sh
cargo install --locked audiotail  # 用较新的 stable 版 Rust 从源码编译
cargo binstall audiotail         # 直接下载预编译的二进制文件
```

每个 [GitHub Release](https://github.com/malleroid/audiotail/releases) 中也附有适用于 Apple 芯片和 Intel 芯片 Mac 的预编译二进制文件。

如果想自己构建，请克隆本仓库并运行 `cargo build --release`，生成的可执行文件位于 `target/release/audiotail`。

## 权限

macOS 不会事先弹窗请求授权，因此请在首次录音前手动设置好。权限是授予启动 audiotail 的那个应用的，通常就是你的终端应用（Terminal、iTerm2、Ghostty 等）。

**系统音频**（必需）：

1. 打开“系统设置 > 隐私与安全 > 录屏与系统录音”（Screen & System Audio Recording）。
2. 在“仅系统录音”（System Audio Recording Only）下，点击 **+** 添加你的终端应用；如果它已在列表中，打开开关即可。
3. 退出终端应用，然后重新打开。

缺少这项权限时，macOS 既不会弹窗也不会报错，tap 只能拿到一片静音。如果应用正在播放声音，但录到的内容连续几秒都没有声音，audiotail 会在 stderr 输出警告。

**麦克风**（仅 `--mic` 需要）：“系统设置 > 隐私与安全 > 麦克风”。如果未获授权，audiotail 会给出提示并退出。

## 用法

### 从列表中选择应用

在终端中直接运行 `audiotail`（不带 `--app`），它会以交互方式询问要录制什么。

1. **应用**：最上面是[配置文件](#配置文件)中定义的短名称，即使对应的应用没有运行也会列出。其下是 Core Audio 当前识别到的应用，辅助进程会归入所属的应用。正在播放声音的应用标有 `>`，并排在前面。直接输入文字即可筛选，按空格选中（可多选），按 Enter 确认。
2. **设置**：包括应用、麦克风（及其增益）、采样率、无声自动停止和输出位置；音频输出到 stdout 时，还会列出 `--tee` 的文件。直接按 Enter 开始录音；要修改某一项，移到对应行后按 Enter。按 Esc 返回上一步，在这个界面按 Esc 则退出。
3. **开始**：如果你是通过 bundle ID 选择的应用，audiotail 会询问是否把这组应用保存为配置文件中的短名称。之后它会打印出一条等效的命令，下次直接运行即可按相同设置录音。

如果命令行和配置文件都没有另行指定，交互模式会在连续 15 分钟无声后停止。stdout 是终端时，录音会保存到 `output_dir`（未设置则为当前目录），文件名由应用名和开始时间组成；stdout 是管道或被重定向时，音频直接输出到 stdout。读取 stdout 的程序会假定音频按启动时的采样率从那里输出，因此在设置界面中不能修改输出位置和采样率；采样率请用 `--rate` 指定。`tee` 一行可以设置同时保存的文件及其采样率（参见[输出到 stdout 的同时保存文件](#输出到-stdout-的同时保存文件)）。

按键从终端读取，提示信息输出到 stderr，因此 stdout 照样可以通过管道传给其他命令。

### 用 `--app` 指定应用

```sh
audiotail --list
```

`--list` 会列出 Core Audio 识别到的进程，包括 PID、是否正在使用麦克风（`INPUT`）或播放声音（`OUTPUT`）、bundle ID 和路径。找到要录制的应用后，把该应用本身的 bundle ID 传给 `--app`：

```sh
audiotail --app com.tinyspeck.slackmacgap -o huddle.wav
```

- audiotail 还会一并录制该应用的辅助进程，即位于应用 `.app` 包内的进程，以及 bundle ID 以“该应用的 bundle ID + 点号”开头的进程。不少应用实际上是由辅助进程播放声音的。
- `--app` 可以指定多次，多个应用的声音会混合成一路音频流。
- 录音过程中新启动或退出的应用也会被自动跟进，检测间隔由 `--poll-ms` 指定（默认 1000 毫秒）。
- 不含点号的值会被视为配置文件中的短名称，例如 `--app meet`。

常用应用的 bundle ID：

| 应用 | `--app` |
| --- | --- |
| Slack | `com.tinyspeck.slackmacgap` |
| Zoom | `us.zoom.xos` |
| Discord | `com.hnc.Discord` |
| Google Chrome | `com.google.Chrome` |

### 输出

默认情况下，audiotail 向 stdout 输出原始 PCM，格式为 16 位有符号小端、单声道、16000 Hz。日志和状态行输出到 stderr。读取端关闭管道后，audiotail 随即退出。

- `--rate <HZ>` 设置采样率（8000 到 192000）。
- `-o <FILE>` 改为输出到文件：扩展名为 `.wav` 时生成 WAV 文件，为 `.flac` 时生成 FLAC 文件（采样率最高 96000 Hz），其他文件名则写入原始 PCM。`-o -` 表示输出到 stdout。
- 如果 `-o <DIR>` 指定的是已存在的目录，会在其中生成名为 `<app>-<YYYY-MM-DD>_<HHMM>.<ext>` 的文件，格式由配置文件中的 `output_format` 决定（未指定时为 WAV）。
- 已存在的文件默认不会被覆盖，需要覆盖时请加上 `--force`。

录音时，如果 stderr 是终端，会显示一行状态信息，包括已录制时长、已写入的数据量、电平表，以及还要无声多久才会自动停止。

```
REC 12:34  3.2 MB  [#######---]  stops after 14:05 more silence
```

按 Ctrl-C 即可停止录音，文件会被正常写完。

录好的音频还可以交给其他工具处理，例如用 [whisper.cpp](https://github.com/ggml-org/whisper.cpp) 或 [speech.cpp](https://github.com/nyosegawa/speech-cpp) 这类语音识别工具转写成文字。

### 输出到 stdout 的同时保存文件

`--tee <FILE|DIR>` 会在向 stdout 输出的同时，把同样的音频写入文件。例如一边用其他工具转写通话，一边保留通话录音。

```sh
audiotail --app us.zoom.xos --tee call.flac --tee-rate 48000 | your-transcriber -
```

- 文件的规则与 `-o` 相同：由扩展名决定格式，指定目录时自动命名。要覆盖已存在的文件，请加上 `--force`。
- `--tee-rate <HZ>` 设置文件的采样率，默认与 `--rate` 相同。这样 stdout 可以保持 16000 Hz 供语音识别使用，文件则以 48000 Hz 保存。
- `--tee` 要求音频输出到 stdout，因此不能与 `-o <FILE>` 同时使用。
- 加上 `--mic` 时，文件为双声道：左声道是应用的声音，右声道是经过 `--mic-gain` 调整后的麦克风声音。stdout 仍是混合后的单声道。这样你自己的声音和对方的声音会分开保存，例如可以在转写时区分是谁在说话。不加 `--mic` 时，文件为单声道。
- 如果 stdout 的读取端退出，audiotail 会给出警告，并继续向文件录音，直到被停止。
- stdout 由单独的线程写入，读取端较慢时不会拖慢文件的写入。如果读取端落后超过 10 秒，audiotail 会给出警告，并跳过 stdout 上的音频；文件中的音频不会被跳过。

### 开始时间与音频中断

从第一个采样开始，audiotail 会让录音的长度与实际经过的时间保持一致。如果一段时间内没有收到音频（例如没有匹配的进程、正在重新创建采集，或者丢了帧），就会按这段时间写入静音，stdout 和文件都一样。因此，开始时间加上录音中的位置，就是这段声音被采集的时间。短于 0.1 秒的中断不做处理；第一个采样之前的时间不会写入。

WAV 和 FLAC 文件会以本地时间记录开始时间，精确到毫秒：WAV 文件写在 INFO 块的 `ICRD` 字段中，FLAC 文件写在 `DATE` 标签中。

### 供程序读取的事件

`--events <PATH>` 会把录音过程中发生的事情以 JSON Lines（每行一个对象）的形式写出。audiotail 会追加写入该文件，文件不存在时自动创建。也可以使用 FIFO 或 `/dev/fd/<N>`，这样不必在磁盘上留下文件：

```sh
audiotail --app us.zoom.xos --events /dev/fd/3 \
  3> >(jq -c 'select(.event == "started")' >&2) | your-transcriber -
```

每个事件都包含 `event` 和 `at`（本地时间，带毫秒的 RFC 3339 格式）。以后可能会增加新的事件或字段，遇到不认识的请直接忽略。

| `event` | 何时出现 | 其他字段 |
| --- | --- | --- |
| `targets` | 采集的进程发生变化时 | `processes`（每项包含 `pid` 和 `bundle_id`）、`mic`（设备名称，没有时为 `null`） |
| `started` | 采集到第一个采样时，`at` 即为该时间 | `rate`、`channels`、`path`（stdout 时为 `null`）、`tee`（`path`、`rate` 和 `channels`，没有时为 `null`） |
| `gap` | 为没有音频的区间写入了静音时 | `offset_ms`（在录音中的位置）、`duration_ms` |
| `stdout_skipped` | 使用 `--tee` 时，因读取端落后而跳过了 stdout 上的音频；stdout 会因此比实际时间晚这么多 | `duration_ms` |
| `stdout_closed` | 使用 `--tee` 时，stdout 的读取端退出了 | |
| `capture_restarted` | 重新创建了采集时；随后会出现 `targets`，音频恢复后还会出现 `gap` | `reason`（`input_changed`、`stalled` 或 `tap_update_failed`） |
| `stopped` | 录音结束时 | `reason`（`signal`、`silence`、`stdout_closed`、`size_limit` 或 `error`）、`duration_ms`（录音的长度） |

### 无声时自动停止

`--stop-after-silence <MINUTES>` 会在连续指定分钟数没有声音后停止录音，避免会议结束了录音还在继续。峰值达到 -60 dBFS 及以上即视为有声音。计时从第一次检测到声音时才开始，因此等待会议开始期间不会被误停。设为 `0` 表示永不停止，这也是非交互模式下的默认值。

### 同时录制麦克风

`--mic` 会同时录制默认输入设备，并把它混入应用的声音中，这样通话双方的声音都在同一个录音里。

```sh
audiotail --app us.zoom.xos --mic -o call.wav
```

- 请佩戴耳机。如果用扬声器外放，麦克风会再次收进应用的声音，导致对方的声音出现两遍，且第二遍略有延迟。
- 麦克风的声音会原样录下，即使你在通话应用中开了静音也一样。
- 两路声音各自保持原有电平。限幅器会把混合后的信号控制在 -1 dBFS 以下，且只在峰值较大时才介入。如果你的声音明显比应用的声音小或大，可以用 `--mic-gain <DB>` 调整，例如 `--mic-gain 12`。
- 录音以麦克风作为时钟基准：应用的声音会经过重采样来跟随麦克风，因此即使长时间录音，两者也不会逐渐错位。

### 录音中切换设备

- 应用的声音在到达输出设备之前就被采集，因此在扬声器和耳机之间切换不会影响录音。
- 使用 `--mic` 时，audiotail 会跟随默认输入设备。默认输入发生变化时（包括拔下正在使用的麦克风、macOS 改用其他设备的情况），会在约 1 秒（`--poll-ms`）内切换到新设备。切换期间以静音填补，录音长度与实际经过的时间保持一致。
- 如果音频中断 2 秒，audiotail 会给出警告并重新创建采集。
- MacBook 合上盖子时，内置麦克风录到的是静音。

## 配置文件

audiotail 会从 `$XDG_CONFIG_HOME/audiotail/config.toml` 读取默认设置和应用的短名称；未设置 `XDG_CONFIG_HOME` 时，则读取 `~/.config/audiotail/config.toml`。配置文件不是必需的。用 `--config <PATH>` 可以改为读取其他文件，`--config none` 则不读取任何配置文件。

```toml
rate = 16000              # --rate 的默认值（8000 到 192000）
stop_after_silence = 15   # --stop-after-silence 的默认值，单位为分钟；0 表示永不停止
output_format = "wav"     # "wav" 或 "flac"：-o 指定目录时使用的格式
output_dir = "~/Recordings/audiotail"   # 交互模式默认的保存目录
mic = false               # --mic 的默认值；可用 --no-mic 关闭
mic_gain = 0              # --mic-gain 的默认值，单位为 dB（-40 到 40）
tee = "~/Recordings/audiotail/"   # 输出到 stdout 时 --tee 的默认值；可用 --no-tee 关闭
tee_rate = 48000          # --tee-rate 的默认值（8000 到 192000）

# --app 的短名称：`audiotail --app meet` 会同时录制这两个浏览器
[apps.meet]
macos = ["com.google.Chrome", "org.mozilla.firefox"]

[apps.slack]
macos = ["com.tinyspeck.slackmacgap"]
```

- 命令行选项的优先级高于配置文件，配置文件又高于内置默认值。例如，`--stop-after-silence 0` 可以取消配置文件中设置的自动停止。
- `tee` 只在音频输出到 stdout 时生效；指定 `-o <FILE>` 时会被忽略。
- 短名称只能由小写字母、数字、`-` 和 `_` 组成。每个短名称按操作系统分别列出 bundle ID。目前只会用到 `macos`；`linux` 可以写，但会被忽略。
- 交互模式保存短名称时，会保留文件中原有的注释和顺序；如果文件不存在，则会自动创建。
- 遇到未知的键或无效的值会直接报错，错误信息会指出文件、行号和具体问题。

## 已知限制

- **浏览器会录下所有标签页的声音。** process tap 只能按进程选择，无法细分到标签页，而 Chromium 系浏览器所有标签页的声音都由同一个辅助进程播放。因此在浏览器里通话时，其他标签页（例如正在播放的视频）的声音也会一起录进去。请把这些标签页静音或关掉，或者改用桌面客户端通话。
- **无法录制 Safari。** Safari 的声音由 Safari.app 之外的系统 WebKit 进程播放，而这个进程可能同时被其他应用使用。
- **无法区分同一应用中的两场会议**，例如同一浏览器两个标签页里各开着一场通话。
- **开启 `--mic` 后，静音时也会录音。** audiotail 无法获取通话应用的静音状态，所以即使对方听不到你说话，你的声音也会被录下来。
- **`--mic` 搭配扬声器会录到回声。** 麦克风会收进扬声器播放的应用声音，导致录音里对方的声音出现两遍。请使用耳机。

## 许可证

[MIT](LICENSE)
