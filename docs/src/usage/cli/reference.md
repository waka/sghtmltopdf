# CLIリファレンス

`sghtmltopdf`コマンドの全オプション。

```sh
sghtmltopdf [OPTIONS] <INPUT.HTML>...
sghtmltopdf server [OPTIONS]
```

上が変換、下が[HTTPサーバ](../server.md)です。

wkhtmltopdfのオプションとの対応(非対応にしたものを含む全一覧)は[wkhtmltopdfオプション対応表](../../migration/wkhtmltopdf-options.md)を参照してください。

## 基本

```sh
# もっとも単純な使い方(フォントはシステムのものが使われる)
sghtmltopdf invoice.html -o invoice.pdf

# 出力先を省略すると入力の拡張子を .pdf にしたもの
sghtmltopdf invoice.html

# 標準入力から読み、標準出力へ書く
cat invoice.html | sghtmltopdf - -o - > invoice.pdf

# 複数のHTMLを順に1つのPDFへまとめる
sghtmltopdf letter.html invoice.html -o all.pdf
```

## 入出力

| オプション | 既定 | 説明 |
|---|---|---|
| `<INPUT.HTML>...` | (必須) | 入力HTML。`-`で標準入力。複数指定すると[1つのPDFにまとめる](#複数の入力) |
| `-o`, `--output <PATH>` | 入力の拡張子を`.pdf`に | 出力先。`-`で標準出力。標準入力から読む場合と、入力が複数の場合は省略できない |
| `--base-url <URL\|DIR>` | 入力HTMLのあるディレクトリ | 相対参照の解決基準。http(s)のURLを渡すと`<base href>`の既定値になる(HTML内の`<base href>`が優先) |
| `--encoding <NAME>` | 自動判定 | 入力の文字エンコーディング。判定順は BOM > `--encoding` > `<meta charset>` > UTF-8 |
| `--streaming` | オフ | [ストリーミングモード](streaming.md)で処理する |

出力ファイルは一時ファイルへ書いてから`rename`されるため、失敗したときに壊れたPDFが残ることはありません。

### 複数の入力

入力を複数並べると、その順に1つのPDFへまとめます。

```sh
sghtmltopdf --cover cover.html --toc letter/index.html invoice/index.html -o all.pdf
```

* それぞれの入力は新しいページから始まります。ページ番号と総ページ数はPDF全体の通し番号です
* CSSと`@page`、`id`とそこへのリンクは入力ごとに独立しています。用紙サイズやマージンのオプションは、各入力の初期値になります
* 表紙(`--cover`)と目次(`--toc`)は先頭に1回だけ入り、目次にはすべての入力の見出しが載ります
* ヘッダー・フッターと`--user-style-sheet`は全体で共通です
* 相対参照は、それぞれの入力があるディレクトリを基準に解決します。`--base-url`を指定すると、すべての入力に適用します
* 読めるローカルファイルも、入力ごとにそのディレクトリの中だけです。`--allow-path`を指定すると、どの入力も許可したディレクトリの中だけを読めます
* PDFのタイトルと言語は最初の入力のものです。タイトルは`--title`があればそちらを使います
* 標準入力(`-`)は入力の1つとして1回だけ指定できます
* 1つでも変換に失敗すると、全体が失敗しPDFは出力されません

wkhtmltopdfと違い、出力先は最後の引数ではなく`-o`で指定します。

## ページ設定

| オプション | 既定 | 説明 |
|---|---|---|
| `-s`, `--page-size <SIZE>` | A4 | `A3`/`A4`/`A5`/`Letter`/`Legal`(大文字小文字を区別しない) |
| `--page-width <LENGTH>` | | 用紙の幅。`--page-size`より優先 |
| `--page-height <LENGTH>` | | 用紙の高さ。`--page-size`より優先 |
| `-O`, `--orientation <O>` | Portrait | `Landscape`は最後に幅と高さを入れ替える |
| `-T`, `--margin-top <LENGTH>` | 1in (96px) | 上マージン |
| `-B`, `--margin-bottom <LENGTH>` | 1in | 下マージン |
| `-L`, `--margin-left <LENGTH>` | 1in | 左マージン |
| `-R`, `--margin-right <LENGTH>` | 1in | 右マージン |

長さの単位は`mm`/`cm`/`in`/`pt`/`px`。
単位を省略するとmmです(wkhtmltopdf互換)。

> CSSの`@page`との関係
>
> これらのオプションは初期値であり、HTMLのCSSに`@page { size: … }`や`@page { margin: … }`が書かれていればそちらが勝ちます(プロパティ単位)。
> wkhtmltopdfとは逆なので注意してください。

## フォント

| オプション | 説明 |
|---|---|
| `--font <PATH>` | 使うフォント(複数指定可)。省略するとシステムフォントを使う |
| `--font-index <N>` | 直前の`--font`に対する、TrueType Collection(`.ttc`)内のフェイス番号 |
| `--gothic-font <PATH>` (+`--gothic-font-index`) | `font-family: sans-serif`の実体 |
| `--serif-font <PATH>` (+`--serif-font-index`) | `font-family: serif`の実体 |
| `--mono-font <PATH>` (+`--mono-font-index`) | `font-family: monospace`の実体 |
| `--disable-system-fonts` | システムフォントを探さない(渡したフォントだけで組む) |

フォントの解決順は「`--font` → `@font-face` → `font-family`名でのシステム探索」。
それでも1つも見つからない場合だけ、システムの`sans-serif`候補が既定フォントになります。

> `--font`を指定しないと出力が実行環境のフォントに依存します。
> サーバ運用やCIで出力を安定させたい場合は`--font`(または`@font-face`)を明示してください。
> 詳しくは[フォント](../../supports/fonts.md)を参照。

`--font`等を明示しても、そこに無いフェース(例えば`font-family: serif`の
イタリック)はシステムから補われるため、出力は実行環境のフォント次第で変わります。
`--disable-system-fonts`はこの探索ごと止めるので、同じHTMLからはどのマシンでも
同じPDFが出ます(補えなかった文字は警告のうえ描かれません)。

## PDFの出力形式・メタデータ

| オプション | 既定 | 説明 |
|---|---|---|
| `--title <TEXT>` | HTMLの`<title>` | PDFの`/Title` |
| `--author` / `--subject` / `--keywords <TEXT>` | | Info辞書の各項目(sghtmltopdf独自) |
| `--creator <TEXT>` | | Info辞書の`/Creator`(XMPでは`xmp:CreatorTool`)。文書を作ったアプリケーション名 |
| `--creation-date <DATE>` | 現在時刻 | `/CreationDate`と`/ModDate`に書く作成日時。ISO 8601(下記) |
| `-d`, `--dpi <DPI>` | 96 | 受け付けるが、レイアウトと用紙は変わらない(wkhtmltopdfと同じ) |
| `--zoom <FACTOR>` | 1.0 | 内容の拡大率。用紙と余白の大きさは変わらない(wkhtmltopdfと同じ)。表紙・目次・`--header-html`・`--footer-html`も拡大する。`@page`のmargin box(`--header-center`などを含む)と、`--header-line`・`--footer-line`の罫線は拡大しない |
| `--enable-smart-shrinking` / `--disable-smart-shrinking` | オフ | wkhtmltopdfと同じく、ページを広げて組み、縮小して描く。ページ幅は常に1.25倍以上、内容がそれより広ければ内容の幅まで(最大2倍)。表紙・目次・`--header-html`・`--footer-html`は、それぞれ別々に縮小する。`@page`のmargin box(`--header-center`などを含む)と、`--header-line`・`--footer-line`の罫線は縮小しない。`--streaming`とは併用できない。両方指定すると、後に指定したほうが有効(wkhtmltopdfと同じ) |
| `-g`, `--grayscale` | オフ | 塗り・線をグレースケール化(sRGB相対輝度) |
| `--no-pdf-compression` | オフ | PDFオブジェクトのFlate圧縮を止める(画像データは対象外) |
| `--tagged` | オフ | タグ付きPDFを出力する。見出し・段落・リスト・表・リンク・代替テキスト付き画像の構造ツリーを書き、ヘッダー・フッター・背景は`Artifact`にする。`--streaming`とは併用できない |

`/Producer`と`/CreationDate`、`/ModDate`は常に書かれます。
`/ModDate`は`/CreationDate`と同じ値です(ファイルは1度しか書かれず、更新されないため)。

`--creation-date`には`2026-10-22`、`2026-10-22T10:30:00+02:00`、`2026-10-22T08:30:00Z`のような
ISO 8601の日付または日時を渡します。オフセットはUTCに直して書かれ、
オフセットの無い時刻はUTCとして読みます。小数秒は切り捨てます。
日時を指定すると、同じ入力・同じオプションから常に同じバイト列のPDFができます
(通常出力でもストリーミングでも。トレーラの`/ID`もファイルの内容から作るため)。
指定しなければ、これまでどおり現在時刻が使われます。

カタログの`/Metadata`には、Info辞書と同じ内容のXMPストリームも書かれます
(`dc:title`、`dc:creator`、`dc:description`、`pdf:Keywords`、`xmp:CreatorTool`、`pdf:Producer`、
`xmp:CreateDate`、`xmp:ModifyDate`。`/Lang`があれば`dc:language`も)。圧縮はされず、値はXMLとしてエスケープされたUTF-8です。
指定されなかった項目は書かれません。PDF/Aの識別情報(`pdfaid`)はまだ書きません。

HTMLの`<html lang>`は、PDFカタログの`/Lang`(文書の言語)になります。
`en-GB`のような地域つきのタグもそのまま書かれ、`lang`が空または無ければ`/Lang`は書かれません。
`p(l`のように言語タグの形をしていない値も書かれず、警告が出ます。
ヘッダー/フッターのHTMLは影響せず、本文のHTMLだけが決めます。

> グレースケールの限界
>
> JPEG(`/DCTDecode`のパススルー)とCMYK画像はデコーダを持たないため、変換されずカラーのまま残ります。

## コンテンツの挙動

| オプション | 説明 |
|---|---|
| `--no-images` | `<img>`とCSS`background-image`を読み込まない |
| `--no-background` | 要素の背景(色・画像)を描かない |
| `--user-style-sheet <PATH>` | ユーザーオリジンのCSS(複数指定可)。UAスタイルより強く、著者CSSより弱い |
| `--minimum-font-size <PX>` | 算出`font-size`の下限 |
| `--disable-external-links` | 外部リンク(http(s))のPDF注釈を作らない |
| `--disable-internal-links` | 内部リンク(`#id`)のPDF注釈を作らない |
| `--keep-relative-links` | 相対URLの外部リンクを絶対化せずそのまま書く |
| `--load-media-error-handling <ignore\|abort>` | 画像・CSS・フォントの取得失敗時の挙動(既定`ignore`) |

## ヘッダー/フッター

2つの方法があります。
同じ側に両方を指定した場合は`--header-html`が優先されます。

### 1. テキストで指定する

`@page`のmargin boxへマップされます。

```
sghtmltopdf report.html \
  --header-center "四半期レポート" \
  --footer-right "[page] / [topage]" \
  --header-line
```

| オプション | 説明 |
|---|---|
| `--header-left` / `--header-center` / `--header-right <TEXT>` | ヘッダーの3分割位置 |
| `--footer-left` / `--footer-center` / `--footer-right <TEXT>` | フッターの3分割位置 |
| `--header-font-name` / `--header-font-size` | ヘッダーのフォント(footerも同様) |
| `--header-line` / `--footer-line` | 罫線を引く |
| `--header-spacing` / `--footer-spacing <MM>` | 本文との間隔。その分だけマージンが増える |
| `--default-header` | タイトルとページ番号の既定ヘッダー |
| `--replace <NAME=VALUE>` | 任意の`[NAME]`を値へ置換(複数指定可) |

プレースホルダは次のものと、`--replace`で定義した名前です。

| プレースホルダ | 値 |
|---|---|
| `[page]` / `[topage]` | 現在ページ / 総ページ数 |
| `[sitepage]` / `[sitepages]` | そのページの入力の中でのページ番号 / その入力のページ数 |
| `[title]` | そのページの入力の`<title>` |
| `[doctitle]` | PDFのタイトル(`--title`、なければ最初の入力の`<title>`) |
| `[webpage]` | そのページの入力のパス(コマンドラインで指定したとおり) |
| `[frompage]` | 常に`1` |
| `[date]` / `[time]` | 変換した日付 / 時刻 |

目次のページでは、`[title]`もPDFのタイトルになり、`[webpage]`は空です。
表紙では`[title]`と`[doctitle]`は`--title`の値です。

`[section]`/`[subsection]`は非対応です。

### 2. HTMLで指定する

HTML文字列は`header_html_content:` / `footer_html_content:`で直接渡せます
(CLI: `--header-html-content` / `--footer-html-content`)。一時ファイルは不要です。
既存の`header_html:` / `footer_html:`は引き続きファイルパスを受け付けます。
同じ側のパスと文字列を同時に指定するとエラーになります。
プレースホルダ・画像・余白の扱いはファイル指定と同じです。
HTTPサーバでも使用できますが、HTMLはクエリ文字列に含まれるためURLの長さ制限とアクセスログに注意してください。

```sh
sghtmltopdf report.html --header-html header.html --footer-html footer.html
```

各ページの余白領域へ、別のHTMLをレンダリングして合成します。
プレースホルダはHTMLのテキストとして置換されます(JavaScriptは実行しません)。

* 余白に入りきらない分はクリップされます(マージンは自動で広がりません)。ただしフッターは上余白より下の全体でクリップされるため、負のマージンなどで下余白より上に引き上げた部分は本文領域の上に描かれます(ヘッダーの余白には描かれません)。`[page]`/`[topage]`と組み合わせると、最終ページだけ署名欄などを本文の下に表示できます。`--enable-smart-shrinking`では本文とフッターを別々に縮小するため、本文がページより広いと、本文の末尾に空けた場所が署名欄より小さくなることがあります。署名欄の高さが固定なら、その1.6倍を空けておけば必ず収まります
* `data:` URLの埋め込み画像を`<img>`と`background-image`で使用できます(PNG / JPEG / WebP / SVG。SVGは`svg` featureが必要)。`--no-images`も適用されます
* リモートURLの画像と外部CSS(`<link rel="stylesheet">`)は、`--allow-remote-assets`を付けたときだけ取得します。付けなければ取得しません。ローカルファイルは常に読みません
* ヘッダー/フッターHTML内の`@font-face`(`<style>`と`<link rel="stylesheet">`)も読み込みます。最初のページを書く前に1度だけ登録され、本文が同じ`@font-face`を宣言している場合は読み込み直しません。本文と同じ名前のフォントは本文のものが優先されます。リモートのフォントは`--allow-remote-assets`を付けたときだけ取得します

## 表紙と目次

```sh
sghtmltopdf report.html --cover cover.html --toc --footer-center "[page]"
```

書き出される順は 表紙 → 目次 → 本文 です。

| オプション | 既定 | 説明 |
|---|---|---|
| `--cover <PATH>` | | 表紙にするHTML。ページ番号に数えず、ヘッダー/フッターも出さない |
| `--toc` | オフ | 目次を本文の前に挿入する(ストリーミングモードでも対応) |
| `--toc-header-text <TEXT>` | `Table of Contents` | 目次の`<h1>` |
| `--toc-level-indentation <WIDTH>` | `1em` | 階層1段ごとのインデント |
| `--toc-text-size-shrink <REAL>` | `0.8` | 階層1段ごとの文字サイズ比 |
| `--disable-dotted-lines` | (引く) | 項目の破線の下線を引かない |
| `--disable-toc-links` | (張る) | 目次から見出しへのリンクを張らない |
| `--enable-toc-back-links` | (張らない) | 見出しから目次へ戻るリンクを張る |
| `--page-offset <N>` | 0 | ページ番号の起点をずらす |

目次のHTML構造と既定スタイルはwkhtmltopdfの既定TOC XSLの出力に合わせてあります(階層は入れ子の`<ul>`、各項目は`<div><a>見出し</a><span>ページ番号</span></div>`)。
見た目を変えたい場合は`--user-style-sheet`でCSSを当ててください(XSLTは非対応)。

見出しは`h1`〜`h6`から集めます。
`id`が無い見出しには自動で宛先名が振られます。

## アクセス制御

| オプション | CLIの既定 | サーバの既定 |
|---|---|---|
| `--enable-local-file-access` / `--disable-local-file-access` | 許可 | 禁止 |
| `--allow-path <PATH>` | 制限なし | 制限なし |
| `--allow-remote-assets` | 禁止 | 禁止 |

`--allow-path`を1つ以上指定すると、ローカル参照はそのディレクトリ配下だけに限定されます。
`<img src>`・外部CSS・`@font-face`のすべてに効きます。

判定は実パス(シンボリックリンクを辿った後のパス)で行います。
指定したディレクトリが存在しない場合は起動時にエラーになります。
黙って無視すると、許可した範囲と実際に効く範囲がずれるためです。

### 基準ディレクトリの外への参照

ローカル参照は既定で基準ディレクトリ(`--base-url`、既定は入力HTMLのあるディレクトリ)の中に閉じます。
`../`で外へ出ようとする参照はエラーになります。
信頼できないHTMLを変換したときに`<img src="../../../../etc/passwd">`のような参照で任意のファイルを読み出されるのを防ぐためです。

`assets/../images/logo.png`のように基準ディレクトリの中で完結する`../`は従来どおり使えます。

外のファイルを意図的に参照する場合は`--allow-path`で範囲を明示してください。
`--allow-path`を指定した場合は、基準ディレクトリではなく許可したディレクトリが境界になります。

```console
$ sghtmltopdf pages/index.html -o out.pdf
error: ../images/logo.png: the reference points outside the base directory (pages).
  To read files outside it, name the directory with --allow-path

$ sghtmltopdf pages/index.html --allow-path . -o out.pdf
```

判定はパス文字列に対して行うため、基準ディレクトリ配下のシンボリックリンクは辿ります。
シンボリックリンクの先まで含めて閉じたい場合は`--allow-path`を使ってください(こちらは実パスで判定します)。

### `/`で始まる参照

`/assets/logo.png`のように`/`で始まる参照は、まず基準ディレクトリからのサイトルート相対(`<基準ディレクトリ>/assets/logo.png`)として解決します。
Railsのアセットパイプラインが出すパスがこの形なので、precompile済みの`public/`を基準ディレクトリにすればそのまま解決できます。

そこにファイルが無い場合に限り、同じ文字列をファイルシステムの絶対パスとして解釈し直します。
`<img src="/var/www/app/public/logo.png">`のような書き方のためのフォールバックです。
このとき読めるかどうかは他の参照と同じ規則で決まります。
絶対パスが基準ディレクトリの中を指していればそのまま読め、外を指していれば`--allow-path`が要ります。

どちらの解釈でもファイルが見つからない場合は、両方のパスを挙げたエラーになります。

## 入力の大きさの制限

要素数がおよそ50万ノードを超えるHTMLはエラーになります。
算出スタイル・ボックスツリー・レイアウト結果がノード数に比例して積み上がるためで、実測では1ノードあたり472B〜1210Bでした。

数千ページ規模の文書でも数十万ノードなので、実在の文書がここに当たることはまずありません。
当たった場合は文書を分割するか、[ストリーミングモード](streaming.md)を使ってください。
ストリーミングモードでは処理済みの部分が随時解放されるため、総量が上限を超えていても変換できます。

テキストの量に比例するメモリはこの上限では抑えられません(要素3個でも10MiBのテキストなら約1.7GiB使います)。
HTTPサーバモードでは`--max-body-size`がその役割を担います。

## ログとexit code

`--log-level <none|error|warn|info>`(既定`info`)、`-q`/`--quiet`(=`--log-level none`)。

| code | 意味 |
|---|---|
| 0 | 成功 |
| 1 | 使用法エラー(不明なオプション、値の形式不正、非対応オプションの指定) |
| 2 | 入力/リソースエラー(ファイルが無い、フォントが読めない、`abort`指定での取得失敗) |
| 3 | レンダリングエラー(ストリーミングモードの制約違反など) |
| 4 | 制限時間超過(HTTPサーバモードの`--timeout`のみ。CLIには時間制限がないため出ません) |
