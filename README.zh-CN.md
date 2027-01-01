# ODIX

[English](README.md) · 简体中文

> 本文是英文 [README.md](README.md) 的简体中文译本。两者如有出入，以英文版为准。

ODIX（Open Dictionary Index & Text，开放词典索引与文本格式）是一种开放、高性能的词典格式，专为快速索引和结构化文本存储而设计。一部词典就是一个只读的 `.odix` 文件；图片、音频等媒体放在可选的标准 `.zip` 资源包中。本仓库包含该格式的规范及其 Rust 参考实现：读取器、写入器、MDict（`.mdx`/`.mdd`）转换器，以及命令行工具 `odix-cli`。

- **规范：**[docs/spec.md](docs/spec.md)（English）· [docs/spec.zh-CN.md](docs/spec.zh-CN.md)（简体中文）
- **状态：**草案 v0.1。v1.0 之前，磁盘格式仍可能变化；参见规范中的待定问题。

简而言之，它能做到：

- **打开耗时恒定。**打开文件只读取一页，其余部分通过内存映射访问；不解压任何内容，也不随词典大小增长。
- **原地搜索。**精确、前缀和模糊词头查询直接在映射的文件中遍历 FST；全文搜索读取倒排索引。一次查询最多解压一个约 16 KB 的块。
- **文件小巧。**词条用 zstd 压缩，并使用由词条本身训练出的训练字典，因此小块也能压得很紧。
- **自带读取规则。**键的规范化和分词方式都声明在文件中，因此每个读取器找到的词条都相同。

文件以 9 字节魔数 `ODIX\0\r\n\x1a\n` 和 64 字节文件头开始（格式版本 1.0，`Header::format_name()` 返回 "ODIX 1.0"）；其他文件一律拒绝（"not an ODIX file"）。META 中注明了配置 `odix-norm-1` 和 `odix-uax29-cjk2-1`；资源 ZIP 带有 `ODIX-UUID=` 注释，转换器将其命名为 `<名称>.res.zip`（与 MDict 读取器使用的名称相同；早期转换器生成的文件可能名为 `<名称>.zip`，读取器仍能找到）。ODIX 在设计阶段曾叫 LDX；那一时期的文件不会被读取。

`crates/odix-tools/tests/convert.rs` 会转换 `tests/data` 中的小型 MDX 词典并检查结果；`crates/odix-cli/tests/cli.rs` 会运行 `odix-cli` 命令。这些测试词典都是专为测试制作的小文件；本仓库不包含任何真实词典的内容。

## Crate

| Crate | 说明 |
|---|---|
| `crates/odix-view` | JSON 词条：规范形式、字段，以及把词条变成 HTML 的视图。 |
| `crates/odix-core` | Android 和 Windows 应用共用的读取器：打开文件、精确/前缀/模糊查询、全文搜索、渲染（紧凑 HTML、Markdown、纯文本）和页面组装。应用通过 `odix-ffi` 调用它。 |
| `crates/odix-build` | 写入器。 |
| `crates/odix-ffi` | 应用使用的原生库：供 DictTango Android 应用使用的 JNI 绑定（`cn.jimex.dict.engine.odix.OdixNative`、`libodix_ffi.so`，用 `bench/build-android-ffi.sh` 构建），以及供 Windows 应用使用的 C API（`odix_ffi.dll`，声明见 [`include/odix.h`](crates/odix-ffi/include/odix.h)，用 `bench/build-windows-ffi.sh` 构建）。 |
| `crates/mdx` | MDict MDX/MDD 读取器（1.2 和 2.0 版，支持键索引加密和 zlib/LZO），供转换器使用，也用作 MDX 基准。 |
| `crates/odix-tools` | `odix-cli` 背后的库（转换、构建、导出、合并、资源 ZIP），`odix-ffi` 也使用该库。 |
| `crates/odix-project` | 词典项目，即词典的可编辑形式：导入、撤销、共享媒体库、构建和检查（见 [docs/project-format.md](docs/project-format.md)）。 |
| `crates/odix-workspace` | 解决方案（`.odixsln`），供编辑器使用的词典项目列表。 |
| `crates/odix-cli` | `odix-cli` 命令（见下文）。 |
| `crates/odix-prefix-bench` | 多词典前缀搜索基准测试（桌面和 Android）。 |
| `bench/readmdict_baseline.py` | 纯 MDX 基准（readmdict），运行 `odix-cli bench` 写出的查询。 |

## 构建

需要 Rust（stable；Windows 上使用 MSVC 工具链）。

```sh
cargo build --release
cargo test --release
```

生成的命令为 `target/release/odix-cli`（Windows 上为 `odix-cli.exe`）。例如，转换一部词典、检查它并与 MDX 对比：

```sh
odix-cli convert path/to/example.mdx -o out --json out/convert.json
odix-cli verify out/example.odix --against path/to/example.mdx
odix-cli bench --mdx path/to/example.mdx --odix out/example.odix --out out/bench
python bench/readmdict_baseline.py path/to/example.mdx out/bench/queries.json out/bench/readmdict.json
```

**MDX 键顺序检查（可选）。**`convert` 可以检查 MDX 的键是否按 MDict 构建工具写入的顺序排列，这需要 DictTango 应用的 C++ 排序模块。构建时会在 `../Android/libCommon/src/main/cpp` 或 `ODIX_SORT_CPP` 指定的文件夹中查找该模块，并用 C++17 编译器编译。找不到时，构建会给出警告并跳过这项检查，其他不受影响。

**Android。**`bench/build-android-ffi.sh` 用 Android NDK（设置 `ANDROID_NDK_HOME`，或传入 NDK 文件夹）为 arm64-v8a、armeabi-v7a 和 x86 构建 `libodix_ffi.so`，并复制到应用的 `libDictEngine/src/main/jniLibs`。`bench/build-android.sh` 为 arm64 手机构建前缀搜索基准测试。两个脚本都使用 NDK 的 Windows 工具链。

**Windows。**`bench/build-windows-ffi.sh` 以静态 C 运行时为 x86_64 构建 `odix_ffi.dll`，并复制到 Windows 应用的 `DictTangoWinUI/Native` 文件夹（或传入的文件夹）。应用通过 P/Invoke 调用 `crates/odix-ffi/include/odix.h` 中的 C API；`cargo test -p odix-ffi` 会用 Android 示例的演示词典测试这套 API。

**页面。**应用可以把词条放进自己的页面，也可以让核心生成整个页面，并在固定位置加入自己的 HTML、CSS 和脚本：见[面向应用的页面组装](docs/page-assembly.md)（英文）。

**Android 示例。**[`examples/android`](examples/android) 是一个小应用，通过 `libodix_ffi.so` 在 ODIX 文件中查词：前缀搜索和全文搜索、在 WebView 中显示词条及其资源，并附带一部演示词典。它的 `build-ffi.sh` 可在 Linux、macOS 或 Windows 上构建该库；详见其 README。

**命令行示例。**[`examples/cli`](examples/cli) 中的脚本（`build.sh` 和 `build.bat`）用 `odix-cli` 构建小型词典：基本用法见 [`Basic`](examples/cli/Basic)，页面和词条模板见 [`WithTemplates`](examples/cli/WithTemplates)，使用 JSON 词条的词典项目见 [`JsonProjects`](examples/cli/JsonProjects)，供浏览的目录树见 [`ContentsTrees`](examples/cli/ContentsTrees)。

## `odix-cli` 命令

`odix-cli --help` 列出所有命令，`odix-cli <命令> --help` 列出其选项。出现任何错误时，命令都会以错误状态退出，脚本可以据此判断。

| 命令 | 作用 |
|---|---|
| `odix-cli convert <x.mdx> [-o folder]` | MDX（及其 MDD 文件，或其 `x.res.zip` 文件）→ `x.odix` + `x.res.zip`，未给出 `-o` 时放在 MDX 旁边，然后对照 MDX 做完整检查。选项：块大小、zstd 训练字典大小和压缩级别、`--no-fts`、`--expand-compact`、`--casefold`（默认跟随 MDX 的 KeyCaseSensitive）、`--strip-chars`（键中要忽略的字符；默认不忽略任何字符，见[键](#键)）、`--link-anchors keep` 或 `ignore`（默认 keep，见[重定向](#键)）、`--no-redirect-hints`、`--no-templates`、`--no-resources`、`--no-verify`、`--json report.json`，以及覆盖 `.odix` 的 `--force`。 `--user-data <文件夹>`（或 MDX 旁边的 `x.user` 文件夹）会把该文件夹中的每个文件存入 [`USER` 段](docs/spec.zh-CN.md#作者数据user)，即作者自己的数据。`--toc <文件>` 给出词典的[目录树](#目录树)，`--no-toc` 则不写入目录树。 |
| `odix-cli build <source.txt…> [-o x.odix]` | MDict 源文本（MdxBuilder 读取的格式）→ `.odix`，然后像 `convert` 一样对照源文本检查。设置依次来自 `--like x.odix`、`--meta x.meta.json`，或存在时的 `<source>.meta.json`（其中的 `custom` 对象可放任意 JSON，会原样写入 META，见 [META `custom`](docs/spec.zh-CN.md#构建器输出)），再由以下选项覆盖：`--title`、`--description` 或 `--description-file`、`--stylesheet`（MDict 紧凑 HTML 样式表）、`--format html, text, markdown or json`、`--languages`、`--author`、`--licence`、`convert` 的键选项和 `--link-anchors`、`--templates <文件夹>`（页面和词条模板，见[模板](#模板)），以及生成 `<名称>.res.zip` 的 `--resources <sources…>`（来源写法同 `odix-cli res pack`）。 作者数据依次来自 `--user-data <文件夹>`、`<source>.user` 文件夹或 `--like` 指定的文件；[目录树](#目录树)依次来自 `--toc x.toc.json`、`<source>.toc.json` 或 `--like` 指定的文件（`--no-toc` 表示不要）。 |
| `odix-cli export <x.odix> [-o x.txt]` | ODIX → MDict 源文本：先是所有词条，然后把每个变体键或重定向键写成 `@@@LINK=` 词条（连同锚点），UTF-8 编码，CRLF 换行。`res://` 链接还原为 MDict 使用的相对链接和 `sound://` 链接，共用的样式表和脚本链接也放回每个词条开头（用 `--keep-links`、`--no-page-head` 可保持原样）。同时在旁边写出 `x.meta.json`（`build` 读取的设置），紧凑 HTML 词典还会写出 `x.stylesheet.txt`，并打印可重新生成该词典的 `build` 命令。用给出的模板构建的词典会写成不含模板的词条，外加 `x.templates` 文件夹。 作者数据写入 `x.user` 文件夹，每个条目一个文件；目录树写入 `x.toc.json`。 |
| `odix-cli merge <x.odix> <patch…> [-o out.odix]` | 应用修改并原地重建文件，旧文件保留为 `x.odix.bak`（`--no-backup` 则不保留）。UUID、设置、给出的模板、`created` 日期、`source` 说明和资源 ZIP 保持不变；META 会加上 `modified` 日期，并在 `source.merges` 中记录这次合并。补丁按顺序应用（见下文）。`--dry-run` 只报告不写入，`--strict` 在有修改找不到目标或冲突时什么也不写，`--force` 会应用有冲突的修改（例如 `base_hash` 已不匹配的），`--resources-add <sources…>` 向资源 ZIP 添加文件。结果检查不通过时，不替换任何文件。 作者数据保持不变。目录树的节点跟随各自的词条；词条被删除的节点变成标题节点，并在报告中列出。 |
| `odix-cli lookup <x.odix> <word> [--brief] [--html] [--json] [--prefix n] [--page]` | 按词典的键规则查词，并按查询顺序以文本形式打印查到的每个词条：保留段落、换行和列表项，去掉标签。每个词条的标题行给出词条编号和 JSON Lines 修改可携带的 `base_hash`。查不到时会列出单词列表中最接近的词。`--brief` 只列出词条而不打印内容，`--html` 打印存储的 HTML，`--json` 输出编号、词头、`base_hash` 和文本。`--prefix n` 则改为列出单词列表的前 n 行，与应用中显示的一样；`--page` 则改为打印整个页面，即套上模板的词条。 |
| `odix-cli res pack <sources…> (-o x.zip or --for x.odix)` | 把 MDD 文件（含其 `.1.mdd`、`.2.mdd` 分卷）、MDX 的资源（其 MDD 文件及旁边零散的 css、js、字体和图片文件）、ZIP 和文件夹打包成一个资源 ZIP。多个来源中有同名文件时，以先出现的为准。`--for` 在 ODIX 文件旁边写出带 `ODIX-UUID=` 注释的 `<名称>.res.zip`；`--uuid` 可手动设置该注释。没有 `--force` 时不覆盖已有文件。 |
| `odix-cli res list <x.mdd, x.zip or folder> [--json]` | 列出文件及其大小。 |
| `odix-cli res extract <x.mdd or x.zip…> -o folder [--force]` | 解压到文件夹。名称中含 `..`、盘符或以斜杠开头的文件会被略过；已存在的文件也会跳过，除非指定 `--force`。 |
| `odix-cli res verify <x.mdd or x.zip…> [--for x.odix]` | 读取每个文件（检查 ZIP 的 CRC），并检查 ZIP 的 UUID 注释。 |
| `odix-cli project import <x.mdx 或 source.txt…> <folder>` | 从 MDX 文件或 MDict 源文本创建[词典项目](#词典项目)，放在新文件夹或空文件夹中。`--expand-compact` 会展开紧凑 HTML 标记，`--no-templates` 会把所有词条共有的标记留在词条中，`--format` 会把词条的 HTML 排成带缩进的多行，`--link-anchors ignore` 会去掉重定向的锚点。 |
| `odix-cli project update <x.odixproj> <x.mdx、x.odix 或 source.txt…> (--newer[=import] \| --other)` | 把项目来源的新版本或另一部词典导入项目，媒体文件也一并导入（除非使用 `--no-media`）。您修改或删除过的内容保持不变。`--dry-run` 只显示将有哪些变化，`--json` 输出全部内容。`--conflicts take`、`--conflicts beside` 和 `--gone delete` 改变处理方式，`--review` 会标记相关词条。 |
| `odix-cli project update <x.odixproj> <edits.jsonl… 或 own.odix>` | 导入对项目自身词典的修改：[补丁](#odix-cli-merge-的补丁)，或已合并修改的构建文件。选项同上。 |
| `odix-cli project build <x.odixproj> [--profile 名称] [-o folder]` | 把项目构建到新文件夹 `build/<配置>/<编号>`，或构建到 `-o` 指定的文件夹（该文件夹必须尚不存在）。自上次构建以来没有变化的媒体文件不会重新打包。`--no-media` 只生成 `.odix` 文件。`--minify` 会去掉不显示的空白和注释；它会改变词条的 `base_hash`，因此读者在未使用该选项的版本上所做的编辑将不再匹配。 |
| `odix-cli project check <x.odixproj>` | 报告无法到达词条或循环的重定向、已链接但缺少的媒体文件、没有目标的目录节点和 `toc://` 链接、无法使用的共享库、任何查询都查不到的词头，以及 JSON 词典中有错误的词条和视图、不符合 `views/schema.json`（JSON Schema）的词条。指向没有词条的词的链接，以及指向词条中不存在的位置的重定向，也会提及。 |
| `odix-cli project info <x.odixproj> [--json]` | 项目的设置、词条数量、来源、目录树，以及共享库和最新构建的路径。 |
| `odix-cli project toc <x.odixproj> [--set 文件 \| --get 文件 \| --remove]` | 显示项目的[目录树](#目录树)，用文件中的目录树替换它们，把它们写入文件，或删除它们。 |
| `odix-cli solution build <x.odixsln> [--profile 名称]` | 依次构建解决方案中的项目，每个项目的构建方式与 `project build` 相同。只要有项目未能构建，命令就会失败。 |
| `odix-cli info <x.odix> [--json]` | 文件头、META、模板、视图、各节，以及资源 ZIP（是否存在、UUID 是否匹配）。 还会列出作者数据条目和目录树。 |
| `odix-cli user list <x.odix> [--json]` | 列出作者数据条目（`USER` 段中作者自己的数据）：大小、存储大小和名称。 |
| `odix-cli user get <x.odix> <name> [-o file]` | 把一个作者数据条目写入文件，或输出到标准输出。 |
| `odix-cli verify <x.odix> [--quick] [--no-resource-read] [--against x.mdx]` | 检查各节的校验和，解码每个词条，确认每个词头和变体键都能查到，读取资源 ZIP 并检查其 UUID。`--against` 还会查询 MDX 的每个键。 读取每个作者数据条目并核对其校验和，并检查目录树。 |
| `odix-cli bench --mdx x.mdx --odix x.odix --out folder` | 把 ODIX 与优化过的 MDX 读取器对比：打开、查询、前缀、模糊和全文搜索。 |

### 键

一个 ODIX 文件只有一个键索引（KEYS）。每个词条保留原样的显示词头，每个重定向保留自己的拼写（VARS）；两者都按规范化后的形式查到：

1. NFKC（全角字母变为 ASCII，`ﬁ` 变为 `fi`）；
2. 大小写折叠，除非词典区分大小写（`convert` 跟随 MDX 的 `KeyCaseSensitive`；`--casefold full, turkic or none` 可覆盖）；
3. 去掉 `--strip-chars` 给出的字符，且只去掉这些字符：`--strip-chars "-"` 让 `e-mail` 和 `email` 成为同一个键，`--strip-chars "-_'’"` 还会忽略下划线和两种撇号，`--strip-chars ""`（默认）不忽略任何字符；
4. 去掉首尾空格，连续空格合并为一个。

空格、句点和重音符号除非列出，否则都保留：`o.k.` 和 `ok`、`café` 和 `cafe` 是不同的键。如果去掉这些字符后键会变为空（例如列出了 `-` 时的词头 `-`），则该键使用未去掉任何字符的文本，词头、重定向和查询都是如此；报告中把这种情况计为空键回退。这些规则存储在 META 中（`normalization`，其中 `strip_chars` 是由单字符字符串组成的数组），每次查询都使用它们，命令行工具和应用都一样（两者都调用 `odix-core`）。

MDX 文件头中的 `StripKey` 不会被使用：报告会显示它的值，并注明已忽略。多个词条可以共用一个键；查询会全部返回，顺序为：先是词头拼写与输入相同的词条，然后是通过拼写与输入相同的重定向找到的词条，再是忽略大小写后匹配的词条，最后是其余词条，每组内按词条顺序排列。

重定向（`@@@LINK=`）先按原样的键查找目标，再按查询所用的同一套键规则查找。仍然找不到的目标会报告为悬空重定向。除非给出 `--no-redirect-hints`，还会在忽略 MDict 标点（`` @_&$/.,-'()[]#<>!``）的情况下再查一次，唯一的匹配会列在重定向提示中；这只用于诊断，不会改变重定向或键。

重定向可以指向词条中的某个位置：`@@@LINK=test#part2` 找到 "test"，应用再滚动到 id 为 `part2` 的元素。`#` 也可能属于词头，因此存在 `C#` 这个键时，`@@@LINK=C#` 指向 `C#`；只有当没有任何内容以整个目标为键，而 `#` 之前的部分是已有的键时，目标才会被拆开。锚点按重定向存放在单独的段（[`ANCH`](docs/spec.zh-CN.md#锚点anch)）中。旧阅读器会忽略该段，从开头打开词条。`--link-anchors ignore` 会去掉锚点，重定向则指向词条开头。报告会统计带锚点的重定向，并列出锚点不在词条中的那些。

### MDict 源文本

MdxBuilder 读取的格式，也是 `build` 读取、`export` 写出的格式：

```text
apple
<link rel="stylesheet" href="dict.css"><b>apple</b> <a href="sound://snd/apple.mp3">♪</a>
</>
Apples
@@@LINK=apple
</>
```

每个词条依次是词头行、词条内容的各行，以及只有 `</>` 的一行。内容为 `@@@LINK=word` 或 `@@@LINK=word#anchor` 的词条是重定向，它会成为所指向词条的变体键。一个词头可以有多个词条。词条之间的空行会被跳过。文件须为 UTF-8（有无 BOM 均可）或带 BOM 的 UTF-16；其他编码会被拒绝，并指出文本从哪一行起不再是 UTF-8。先 `export` 再 `build` 得到的是同一部词典：这一往返在每部测试词典和一部大型真实词典上都测试过。

### 模板

各页面共用的标记只在文件的 `TMPL` 节中存一次，而不是存在每个词条里：页面头部（CSS、脚本）、页面的页眉和页脚，以及每个词条的页眉和页脚（见[规范](docs/spec.zh-CN.md)中的“模板”）。`build` 通过以下两种方式之一得到模板。

**从词条中提取**（默认方式，`convert` 总是这样做）。每个词条开头的 `<link>`、`<script src>` 和 `<style>` 标签移到页面头部，所有 HTML 词条共同的开头和结尾文本成为词条页眉和页脚。`--no-templates` 关闭此功能。Markdown 和纯文本词条不做处理。

**由文件夹给出**：`build --templates <文件夹>`。文件夹中可放以下五个文件中的任意几个，每个文件对应一个部分：

| 文件 | 部分 | 插入位置 |
|---|---|---|
| `page_head.html` | `page_head` | `<head>` 之内 |
| `body_header.html` | `body_header` | `<body>` 开头，一次 |
| `body_footer.html` | `body_footer` | `<body>` 末尾，一次 |
| `entry_header.html` | `entry_header` | 每个词条之前 |
| `entry_footer.html` | `entry_footer` | 每个词条之后 |

缺少的文件即为空部分，但文件夹中至少要有其中一个；其他文件会被忽略。文件须为 UTF-8；BOM 和文件末尾的换行会被去掉。链接与词条中的一样会被改写（`style.css` 变为 `res://style.css`）。词条部分可以使用 `{{headword}}`、`{{entry_id}}`、`{{anchor}}` 和 `{{dict_title}}`，页面部分只能使用 `{{dict_title}}`，由阅读器填入。给出的模板适用于所有内容类型，因此 Markdown 和纯文本词典也可以有 CSS。词条按原样存储，META 的 `source.templates` 为 `"given"`。

未给出 `--templates` 时，`build` 会使用第一个源文件旁的 `<源文件名>.templates` 文件夹（如果存在），其次是 `--like` 文件中给出的模板。对于用给出的模板构建的词典，`export` 会写出不含模板的词条和 `<名称>.templates` 文件夹，因此先 `export` 再 `build` 不需要任何选项；`merge` 会原样保留模板。`odix-cli lookup <x.odix> <word> --page` 打印阅读器组装出的页面。参见 [`examples/cli/WithTemplates`](examples/cli/WithTemplates)。

### JSON 词条

词条可以是一个 JSON 对象，字段由您自己决定。词条以 JSON 形式存储，显示时由您编写的视图转换为 HTML，因此改变词典的外观不需要改动词条。全部规则见[规范](docs/spec.zh-CN.md#json)。

在源文本中，每个词条的内容是一个 JSON 对象，可以写成任意多行。重定向的写法与其他源文本相同：

```text
run
{
  "senses": [
    { "id": "run-1", "definition": "to move <b>quickly</b>", "see": ["jog"] }
  ]
}
</>
ran
@@@LINK=run
</>
```

视图放在源文本旁的 `<源文件名>.views` 文件夹中，或用 `--views` 指定的文件夹中。`entry.html` 是词条的视图，可以包含该文件夹中的其他视图：

```html
<h1>{{ headword }}</h1>
{% for s in entry.senses %}
  <p id="{{ s.id }}">{{ s.definition|markup }}</p>
  {% for w in s.see %}<a href="{{ w|entry_link }}">{{ w }}</a>{% endfor %}
{% endfor %}
```

- `{{ … }}` 会做 HTML 转义。`|markup` 会把字符串完全按您所写的样子输出，包括自定义标签和脚本。脚本中的值请使用 `|tojson`：HTML 转义不能保证它在脚本中是安全的。脚本由您自己负责。
- 视图和标记中的链接要写成 `entry://word` 和 `res://path/file.png`。它们不会像 MDict 的相对链接那样被改写。
- `<源文件名>.meta.json` 说明各字段的含义，供搜索和检查使用：

```json
{
  "title": "My words",
  "content": "json",
  "casefold": "full",
  "json": { "no_search": ["/**/id"], "markup": ["/**/definition"], "words": ["/**/see/*"] }
}
```

`build` 会渲染每个词条。如果有词条出错，它会列出前 20 个，并且不写出任何文件。`export` 会写出词条、设置和视图，`build` 可以用它们生成同一部词典。`merge` 也接受 JSON 形式的修改，见[下文](#odix-cli-merge-的补丁)。[词典项目](#词典项目)也可以包含 JSON 词条，视图放在项目的 `views` 文件夹中。早于此功能的 `odix-cli` 和应用会拒绝打开这样的文件。

### 目录树

词典可以有一棵或多棵供浏览的树，例如“目录”或“专题”，存放在 [`TOCS` 段](docs/spec.zh-CN.md#目录)中。`build`、`convert` 和 `project import` 从 JSON 文件读取它们：源文件旁的 `<源文件名>.toc.json`；`build` 和 `convert` 也可以用 `--toc` 给出文件：

```json
{"title": "目录", "children": [
  {"title": "使用说明", "entry": "guide"},
  {"title": "语法", "expanded": true, "children": [
    {"title": "不规则动词", "entry": "verbs", "anchor": "irregular"},
    {"entry": "bank", "index": 1}
  ]}
]}
```

`entry` 按词典的[键规则](#键)查找，也可以是重定向；词头相同的词条用 `index` 区分，从 0 开始。没有 `entry` 的节点是标题节点，没有 `title` 的节点显示词头。报告会列出词条或位置不存在的节点。全部字段以及含多棵树的文件见 [docs/toc-input.md](docs/toc-input.md)。DictTango 应用在阅读模式中显示目录树；供其他应用使用的库函数见[同一文档](docs/toc-input.md#for-applications)。[`examples/cli/ContentsTrees`](examples/cli/ContentsTrees) 中有可供试用的脚本。

`convert` 和 `project import` 还会查找 DictTango 应用为 MDX 显示的其他目录文件：MDX 旁边的 `<名称>.toc.ncx`，以及资源中的 `_table_of_content.json`、`<名称>.toc.json` 或扩展名为 `.ncx` 的同名文件。以找到的第一个为准。如果它无法读取，报告会说明原因，生成的词典则没有目录树。`.ncx` 是 EPUB 2 电子书的目录格式，`--toc` 也接受这种文件。

### 词典项目

项目是词典的可编辑形式：一个包含设置（`.odixproj`）、词条数据库、模板和媒体文件的文件夹。`project import` 创建项目，`project build` 由项目生成 `.odix` 文件及其 `.res.zip`：

```sh
odix-cli project import example.mdx example
odix-cli project check example/example.odixproj
odix-cli project build example/example.odixproj --profile release
```

新项目有两个构建配置：默认的 `draft` 速度快，不含全文索引；`release` 压缩率更高，包含全文索引，并会检查结果。每次构建都写入新的编号文件夹，编号最大的就是当前构建。

来源有了新版本时，用 `project update` 导入项目：

```sh
odix-cli project update example/example.odixproj example-2027.mdx --newer --dry-run
odix-cli project update example/example.odixproj example-2027.mdx --newer
```

只在来源中有变化的词条会换成新文本，新词条会被添加。您修改、删除或重命名过的词条保持原样；双方都修改过的词条保留您的版本，并列为冲突。导入前会先创建快照，ODIX Studio 可以一步撤销整个导入。使用 `--other` 时，会添加另一部词典的词条。新的媒体文件放入单独的资源包：新版本的文件会取代旧文件，另一部词典的文件绝不会取代您的文件。DictTango 导出的 ODIX 补丁不需要这两个选项：`project update example/example.odixproj edits.jsonl`。见 [Importing into a project](docs/project-format.md#importing-into-a-project)。

旧版本创建的项目在首次以写入方式打开时，会先在 `backups` 文件夹中保存一份副本，再转换为当前的数据库格式。此后旧版本将无法打开该项目。

多部词典共用的媒体文件（如样式表或字体）可以放在一个共享库（`.odixlib`）中。项目在设置中引用它，每次构建都会打包库中当时的文件。见[共享库](docs/project-format.md#shared-libraries)。项目不变时，每次构建的结果逐字节相同。解决方案（`.odixsln`）是一个项目列表，`solution build` 按其中指定的配置构建已标记的项目。格式说明见 [docs/project-format.md](docs/project-format.md)。

### `odix-cli merge` 的补丁

**MDict 源文本**（`.txt`）：每个词头的词条和重定向替换文件中该词头原有的词条和重定向；新词头则会被添加。内容为 `@@@DELETE` 的词条会删除该词头及其重定向。

**JSON Lines**（`.jsonl` 或 `.json`），每行一个修改，也是应用导出编辑内容所用的格式：

```text
{"op": "replace", "headword": "cat", "html": "<b>cat</b> …", "base_hash": "c1f0182ef1741e75"}
{"op": "add", "headword": "catnip", "html": "…"}
{"op": "delete", "headword": "bank", "index": 1}
{"op": "note-before", "headword": "dog", "html": "<p>…</p>"}
{"op": "note-after", "headword": "dog", "html": "<p>…</p>"}
{"op": "redirect", "key": "hound", "target": "dog"}
{"op": "redirect", "key": "puppy", "target": "dog", "anchor": "young"}
{"op": "unlink", "key": "kitty"}
```

如果词典的词条是 [JSON](#json-词条)，`replace` 和 `add` 用 `json` 代替 `html`：其值是词条的文本，**写成一个字符串**，这样处理补丁的程序就不会改动其中的数字写法或字段顺序：

```text
{"op": "replace", "headword": "run", "json": "{\"senses\": [{\"id\": \"run-1\", \"definition\": \"to move <b>fast</b>\"}]}", "base_hash": "00aa3bf2b2567935"}
```

`replace`、`delete` 和两种注释作用于该词头的所有词条；词头有多个词条时，也可以用 `index`（从 0 开始）指定其中一个。带有 `base_hash`（词条 HTML 的 XXH3-64，JSON 词条则为所存 JSON 的 XXH3-64，即 `odix-cli lookup` 显示的值）时，如果该词条之后已被修改，这项修改会作为冲突跳过。对于 JSON 词条，`base_hash` 还说明所指的是该词头的哪个词条，无论它现在排在第几；`index` 是词条在合并前的位置，只在有多个相同词条时用来选择。`delete` 也可写作 `hide`。词头先按拼写匹配，否则按词典的键规则匹配。目标被删除的重定向会被去掉并报告。`anchor` 可以省略，是重定向在词条中指向的位置；`target` 始终是整个词，即使其中含有 `#`。

源文本补丁使用词典词条本身的内容类型。JSON Lines 中的 `html` 始终是 HTML，因此如何处理取决于词典的内容类型：

| 内容类型 | 带有 `html` 的修改 |
| --- | --- |
| HTML | 原样采用。 |
| 紧凑 HTML | 采用；但如果 HTML 中含有会被当作样式标记的内容（`` `1` ``），则视为冲突。请把其中的反引号写成 `&#96;`。 |
| Markdown | 采用，因为 Markdown 中可以有 HTML。注释自成一块，与词条正文之间隔一个空行。如果 HTML 经 Markdown 处理后会显示成别的内容，则视为冲突，例如元素内部有空行，或块级元素之外有 `*` 等 Markdown 语法。放在 `<div>` 中且没有空行的 HTML 总能保持原样。 |
| 纯文本 | 拒绝，因为标签会直接显示出来。合并会停止，什么也不写，加上 `--force` 也一样。请改用源文本补丁。 |
| JSON | 同样拒绝，注释也不例外。带有 `json` 的修改只适用于这种类型，其他类型会拒绝它们。 |

`delete`、`redirect` 和 `unlink` 不含 HTML，适用于所有内容类型。冲突的修改会被列出并跳过，`--force` 则会应用它们。在两种补丁中，`build` 会拒绝的 JSON 词条同样视为冲突，但 `--force` 也不会应用它。

## 许可证

代码和规范采用以下任一许可证授权，由你选择：

- Apache License, Version 2.0（[LICENSE-APACHE](LICENSE-APACHE)）
- MIT license（[LICENSE-MIT](LICENSE-MIT)）

除非你明确另行声明，你有意提交以纳入本作品的任何贡献（按 Apache-2.0 许可证的定义）均按上述方式双重授权，不附加任何其他条款或条件。
