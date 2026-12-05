//! 応答(`format=lines`)を出力の形にする。
//!
//! - text: 行の文字を改行でつなぐ(API の format=text と同じ)
//! - lines: `信頼度<TAB>h|v<TAB>文字`(v = 縦書きの行)
//! - json: 応答そのもの(縮めて送ったときは、位置を元の画像の画素に直したもの)
//! - md: ブロックを読む順に Markdown(本文はブロックの行ごとに改行する。ブロックの text は行を区切りなしでつないでいるため)。表は HTML の表のまま(Markdown の表では結合セルを表せない)。
//!   表の HTML は OCR の出力なのでそのまま埋め込まず、`tr`・`td`・`th` と結合の数だけを残して作り直す
//! - hocr: hOCR 1.2(XHTML)。行ごとに `ocr_line`
//! - alto: ALTO 4。行ごとに `TextLine` と `String`
//! - csv: 行の一覧(`file,index,text,confidence,vertical,x0,y0,x1,y1`)

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Text,
    Lines,
    Json,
    Md,
    Hocr,
    Alto,
    Csv,
}

impl Format {
    pub const ALL: [&'static str; 7] = ["text", "lines", "json", "md", "hocr", "alto", "csv"];

    pub fn parse(s: &str) -> Option<Format> {
        Some(match s {
            "text" => Format::Text,
            "lines" => Format::Lines,
            "json" => Format::Json,
            "md" => Format::Md,
            "hocr" => Format::Hocr,
            "alto" => Format::Alto,
            "csv" => Format::Csv,
            _ => return None,
        })
    }

    /// ファイルに書くときの拡張子
    pub fn extension(self) -> &'static str {
        match self {
            Format::Text => "txt",
            Format::Lines => "tsv",
            Format::Json => "json",
            Format::Md => "md",
            Format::Hocr => "hocr",
            Format::Alto => "alto.xml",
            Format::Csv => "csv",
        }
    }

    /// layout=true が要るか
    pub fn needs_layout(self) -> bool {
        self == Format::Md
    }
}

/// 1 行
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub text: String,
    pub bbox: [f64; 4],
    pub confidence: f64,
    pub vertical: bool,
}

pub fn lines(body: &Value) -> Vec<Line> {
    body.get("lines")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|l| {
                    let b = l.get("bbox").and_then(Value::as_array);
                    let n = |i: usize| {
                        b.and_then(|b| b.get(i))
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0)
                    };
                    Line {
                        text: l
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        bbox: [n(0), n(1), n(2), n(3)],
                        confidence: l.get("confidence").and_then(Value::as_f64).unwrap_or(0.0),
                        vertical: l.get("vertical").and_then(Value::as_bool).unwrap_or(false),
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 位置(lines・blocks の bbox と width・height)を倍率で直す。縮めて送った結果を元の画像の画素に戻すのに使う
pub fn rescale(body: &mut Value, sx: f64, sy: f64, orig_w: u32, orig_h: u32) {
    if (sx - 1.0).abs() < 1e-9 && (sy - 1.0).abs() < 1e-9 {
        return;
    }
    for key in ["lines", "blocks"] {
        if let Some(items) = body.get_mut(key).and_then(Value::as_array_mut) {
            for it in items {
                if let Some(b) = it.get_mut("bbox").and_then(Value::as_array_mut) {
                    for (i, v) in b.iter_mut().enumerate() {
                        if let Some(f) = v.as_f64() {
                            let s = if i % 2 == 0 { sx } else { sy };
                            *v = serde_json::json!(((f * s) * 10.0).round() / 10.0);
                        }
                    }
                }
            }
        }
    }
    if body.get("width").is_some() {
        body["width"] = orig_w.into();
    }
    if body.get("height").is_some() {
        body["height"] = orig_h.into();
    }
}

/// 出力の形にする。`name` は hOCR・ALTO・CSV に入れる画像の名前
pub fn render(fmt: Format, body: &Value, name: &str) -> String {
    match fmt {
        Format::Text => to_text(body),
        Format::Lines => lines(body)
            .iter()
            .map(|l| {
                format!(
                    "{:.3}\t{}\t{}\n",
                    l.confidence,
                    if l.vertical { 'v' } else { 'h' },
                    l.text
                )
            })
            .collect(),
        Format::Json => serde_json::to_string_pretty(body).unwrap_or_default() + "\n",
        Format::Md => to_md(body),
        Format::Hocr => to_hocr(body, name),
        Format::Alto => to_alto(body, name),
        Format::Csv => to_csv(body, name, true),
    }
}

pub fn to_text(body: &Value) -> String {
    if let Some(t) = body.get("text").and_then(Value::as_str) {
        return format!("{t}\n");
    }
    let ls = lines(body);
    let mut s = ls
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    s.push('\n');
    s
}

pub fn to_md(body: &Value) -> String {
    let Some(blocks) = body.get("blocks").and_then(Value::as_array) else {
        return to_text(body);
    };
    let mut bs: Vec<&Value> = blocks.iter().collect();
    bs.sort_by_key(|b| b.get("order").and_then(Value::as_i64).unwrap_or(i64::MAX));
    let all = lines(body);
    let mut out = Vec::new();
    for b in bs {
        // ブロックの text は行を区切りなしでつないだもの。行の番号があれば、行ごとに改行して作り直す
        let own = b.get("text").and_then(Value::as_str).unwrap_or("");
        let idx: Option<Vec<usize>> = b.get("lines").and_then(Value::as_array).map(|a| {
            a.iter()
                .filter_map(|i| i.as_u64().map(|i| i as usize))
                .collect()
        });
        let by_lines = |sep: &str| match &idx {
            Some(v) if !v.is_empty() && v.iter().all(|&i| i < all.len()) => v
                .iter()
                .map(|&i| all[i].text.as_str())
                .collect::<Vec<_>>()
                .join(sep),
            _ => own.to_string(),
        };
        match b.get("type").and_then(Value::as_str).unwrap_or("") {
            "title" => out.push(format!("## {}", by_lines(" "))),
            "table" if b.get("html").and_then(Value::as_str).is_some() => {
                out.push(sanitize_table(b["html"].as_str().unwrap()))
            }
            "figure" => out.push(format!("*(図)* {own}").trim().to_string()),
            "header" | "footer" => {}
            _ => out.push(by_lines("\n")),
        }
    }
    let mut s = out
        .into_iter()
        .filter(|x| !x.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    s.push('\n');
    s
}

/// 表の HTML を作り直す。残すのは `tr`・`td`・`th` と rowspan・colspan(50 まで)だけ。セルの文字はタグを外して逃がす
pub fn sanitize_table(h: &str) -> String {
    let mut lines = vec!["<table>".to_string()];
    for row in elements(h, &["tr"]) {
        let mut tds = String::new();
        for cell in elements(&row.inner, &["td", "th"]) {
            let mut span = String::new();
            for attr in ["rowspan", "colspan"] {
                if let Some(n) = attr_number(&row_attr(&cell.attrs), attr) {
                    span.push_str(&format!(" {attr}=\"{}\"", n.min(50)));
                }
            }
            let text = escape(unescape(&strip_tags(&cell.inner)).trim());
            tds.push_str(&format!("<{0}{span}>{text}</{0}>", cell.name));
        }
        lines.push(format!("<tr>{tds}</tr>"));
    }
    lines.push("</table>".into());
    lines.join("\n")
}

fn row_attr(a: &str) -> String {
    a.to_ascii_lowercase()
}

struct Elem {
    name: String,
    attrs: String,
    inner: String,
}

/// `<name ...>inner</name>` を順に拾う(大文字小文字を問わない。入れ子は考えない)
fn elements(h: &str, names: &[&str]) -> Vec<Elem> {
    let lower = h.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(off) = lower[i..].find('<') {
        let start = i + off;
        let rest = &lower[start + 1..];
        let Some(name) = names.iter().find(|n| {
            rest.starts_with(**n)
                && rest[n.len()..].starts_with(|c: char| c == '>' || c.is_ascii_whitespace())
        }) else {
            i = start + 1;
            continue;
        };
        let Some(gt) = lower[start..].find('>') else {
            break;
        };
        let open_end = start + gt + 1;
        let close = format!("</{name}>");
        let Some(cl) = lower[open_end..].find(&close) else {
            break;
        };
        out.push(Elem {
            name: name.to_string(),
            attrs: h[start + 1 + name.len()..open_end - 1].to_string(),
            inner: h[open_end..open_end + cl].to_string(),
        });
        i = open_end + cl + close.len();
    }
    out
}

fn attr_number(attrs: &str, name: &str) -> Option<u32> {
    let p = attrs.find(name)?;
    let rest = attrs[p + name.len()..]
        .trim_start()
        .strip_prefix('=')?
        .trim_start()
        .trim_start_matches(['"', '\'']);
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

/// よく出る文字参照だけを戻す(&amp; &lt; &gt; &quot; &#39; &apos; &nbsp; &#N; &#xH;)
pub fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        rest = &rest[p..];
        let Some(semi) = rest[..rest.len().min(12)].find(';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..semi];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                u32::from_str_radix(&ent[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// HTML・XML の文字と属性の値として逃がす
pub fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#x27;"),
            _ if (c as u32) < 0x20 && c != '\t' && c != '\n' => {} // XML に入れられない制御文字は落とす
            _ => o.push(c),
        }
    }
    o
}

fn dims(body: &Value) -> (i64, i64) {
    let g = |k| body.get(k).and_then(Value::as_i64).unwrap_or(0);
    (g("width"), g("height"))
}

fn ri(f: f64) -> i64 {
    f.round() as i64
}

pub fn to_hocr(body: &Value, name: &str) -> String {
    let (w, h) = dims(body);
    let mut s = String::new();
    s.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    s.push_str("<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Transitional//EN\" \"http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd\">\n");
    s.push_str("<html xmlns=\"http://www.w3.org/1999/xhtml\" xml:lang=\"ja\" lang=\"ja\">\n<head>\n<title></title>\n");
    s.push_str("<meta http-equiv=\"Content-Type\" content=\"text/html; charset=utf-8\" />\n");
    let model = body.get("model").and_then(Value::as_str).unwrap_or("");
    s.push_str(&format!(
        "<meta name=\"ocr-system\" content=\"Yasumaro {}\" />\n",
        escape(model)
    ));
    s.push_str("<meta name=\"ocr-capabilities\" content=\"ocr_page ocr_carea ocr_line ocrx_word\" />\n</head>\n<body>\n");
    s.push_str(&format!("<div class=\"ocr_page\" id=\"page_1\" title=\"image &quot;{}&quot;; bbox 0 0 {w} {h}; ppageno 0\">\n", escape(name)));
    s.push_str(&format!(
        "<div class=\"ocr_carea\" id=\"block_1_1\" title=\"bbox 0 0 {w} {h}\">\n"
    ));
    for (i, l) in lines(body).iter().enumerate() {
        let [x0, y0, x1, y1] = l.bbox.map(ri);
        let conf = ri(l.confidence * 100.0);
        let dir = if l.vertical {
            " data-vertical=\"true\""
        } else {
            ""
        };
        s.push_str(&format!(
            "<span class=\"ocr_line\" id=\"line_1_{n}\" title=\"bbox {x0} {y0} {x1} {y1}; x_wconf {conf}\"{dir}><span class=\"ocrx_word\" id=\"word_1_{n}\" title=\"bbox {x0} {y0} {x1} {y1}; x_wconf {conf}\">{t}</span></span>\n",
            n = i + 1,
            t = escape(&l.text)
        ));
    }
    s.push_str("</div>\n</div>\n</body>\n</html>\n");
    s
}

pub fn to_alto(body: &Value, name: &str) -> String {
    let (w, h) = dims(body);
    let model = body.get("model").and_then(Value::as_str).unwrap_or("");
    let mut s = String::new();
    s.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    s.push_str("<alto xmlns=\"http://www.loc.gov/standards/alto/ns-v4#\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:schemaLocation=\"http://www.loc.gov/standards/alto/ns-v4# http://www.loc.gov/alto/v4/alto-4-4.xsd\">\n");
    s.push_str("<Description>\n<MeasurementUnit>pixel</MeasurementUnit>\n");
    s.push_str(&format!(
        "<sourceImageInformation><fileName>{}</fileName></sourceImageInformation>\n",
        escape(name)
    ));
    s.push_str(&format!(
        "<OCRProcessing ID=\"OCR_0\"><ocrProcessingStep><processingSoftware><softwareCreator>Belay Works</softwareCreator><softwareName>Yasumaro</softwareName><softwareVersion>{}</softwareVersion></processingSoftware></ocrProcessingStep></OCRProcessing>\n",
        escape(model)
    ));
    s.push_str("</Description>\n<Layout>\n");
    s.push_str(&format!("<Page ID=\"P1\" PHYSICAL_IMG_NR=\"1\" WIDTH=\"{w}\" HEIGHT=\"{h}\">\n<PrintSpace HPOS=\"0\" VPOS=\"0\" WIDTH=\"{w}\" HEIGHT=\"{h}\">\n"));
    s.push_str(&format!(
        "<TextBlock ID=\"B1\" HPOS=\"0\" VPOS=\"0\" WIDTH=\"{w}\" HEIGHT=\"{h}\" LANG=\"ja\">\n"
    ));
    for (i, l) in lines(body).iter().enumerate() {
        let [x0, y0, x1, y1] = l.bbox.map(ri);
        let (lw, lh) = (x1 - x0, y1 - y0);
        let rot = if l.vertical { " ROTATION=\"90\"" } else { "" };
        s.push_str(&format!(
            "<TextLine ID=\"L{n}\" HPOS=\"{x0}\" VPOS=\"{y0}\" WIDTH=\"{lw}\" HEIGHT=\"{lh}\"><String ID=\"S{n}\" HPOS=\"{x0}\" VPOS=\"{y0}\" WIDTH=\"{lw}\" HEIGHT=\"{lh}\" WC=\"{wc:.3}\"{rot} CONTENT=\"{t}\"/></TextLine>\n",
            n = i + 1,
            wc = l.confidence,
            t = escape(&l.text)
        ));
    }
    s.push_str("</TextBlock>\n</PrintSpace>\n</Page>\n</Layout>\n</alto>\n");
    s
}

pub const CSV_HEADER: &str = "file,index,text,confidence,vertical,x0,y0,x1,y1\n";

/// CSV(RFC 4180)。`header` が false なら見出しの行を付けない(まとめて標準出力に出すとき)
pub fn to_csv(body: &Value, name: &str, header: bool) -> String {
    let mut s = if header {
        CSV_HEADER.to_string()
    } else {
        String::new()
    };
    for (i, l) in lines(body).iter().enumerate() {
        let [x0, y0, x1, y1] = l.bbox;
        s.push_str(&format!(
            "{},{},{},{:.4},{},{x0},{y0},{x1},{y1}\n",
            csv_field(name),
            i,
            csv_field(&l.text),
            l.confidence,
            l.vertical
        ));
    }
    s
}

fn csv_field(s: &str) -> String {
    // 表計算ソフトが式として読む先頭の文字(= + - @)は、' を前に付けて文字にする
    let s = if s.starts_with(['=', '+', '-', '@']) {
        format!("'{s}")
    } else {
        s.to_string()
    };
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> Value {
        json!({
            "lines": [
                {"text": "請求書", "bbox": [10, 20, 110, 50], "confidence": 0.99, "vertical": false},
                {"text": "合計 <1,200円> & \"税込\"", "bbox": [10.4, 60, 300, 90], "confidence": 0.71234, "vertical": true}
            ],
            "width": 400, "height": 300, "model": "model-x",
            "usage": {"credits": 1, "free": 1, "prepaid": 0, "metered": 0},
            "blocks": [
                {"type": "table", "order": 2, "bbox": [0,0,1,1], "text": "", "lines": [],
                 "html": "<table><TR><td rowspan=\"999\" onclick=\"x()\">a&amp;b<script>alert(1)</script></td><th colspan=2>見出し</th></TR></table>"},
                {"type": "title", "order": 0, "bbox": [0,0,1,1], "text": "請求書", "lines": [0]},
                {"type": "header", "order": 1, "bbox": [0,0,1,1], "text": "ページ上", "lines": []},
                {"type": "figure", "order": 3, "bbox": [0,0,1,1], "text": "", "lines": []},
                {"type": "text", "order": 4, "bbox": [0,0,1,1], "text": "請求書合計", "lines": [0, 1]},
                {"type": "text", "order": 5, "bbox": [0,0,1,1], "text": "番号が外れた", "lines": [9]}
            ]
        })
    }

    #[test]
    fn text_joins_lines() {
        assert_eq!(
            render(Format::Text, &sample(), "a.png"),
            "請求書\n合計 <1,200円> & \"税込\"\n"
        );
    }

    #[test]
    fn lines_is_tsv() {
        let s = render(Format::Lines, &sample(), "a.png");
        assert_eq!(s.lines().next().unwrap(), "0.990\th\t請求書");
        assert!(s.lines().nth(1).unwrap().starts_with("0.712\tv\t"));
    }

    #[test]
    fn md_orders_blocks_and_sanitizes_tables() {
        let s = render(Format::Md, &sample(), "a.png");
        assert!(s.starts_with("## 請求書\n\n<table>"), "{s}");
        assert!(!s.contains("ページ上"));
        assert!(!s.contains("onclick"));
        assert!(!s.contains("<script"));
        assert!(s.contains("<td rowspan=\"50\">a&amp;balert(1)</td>"), "{s}");
        assert!(s.contains("<th colspan=\"2\">見出し</th>"));
        assert!(s.contains("*(図)*\n\n請求書\n合計 <1,200円>"), "{s}");
        assert!(s.trim_end().ends_with("番号が外れた"));
    }

    #[test]
    fn md_without_blocks_falls_back_to_text() {
        let mut b = sample();
        b.as_object_mut().unwrap().remove("blocks");
        assert_eq!(render(Format::Md, &b, "a"), render(Format::Text, &b, "a"));
    }

    #[test]
    fn hocr_has_page_and_lines_escaped() {
        let s = render(Format::Hocr, &sample(), "p&1.png");
        assert!(s.contains("title=\"image &quot;p&amp;1.png&quot;; bbox 0 0 400 300; ppageno 0\""));
        assert!(s.contains(
            "class=\"ocr_line\" id=\"line_1_1\" title=\"bbox 10 20 110 50; x_wconf 99\""
        ));
        assert!(s.contains("合計 &lt;1,200円&gt; &amp; &quot;税込&quot;"));
        assert!(s.contains("data-vertical=\"true\""));
        assert_eq!(s.matches("class=\"ocr_line\"").count(), 2);
    }

    #[test]
    fn alto_has_textlines() {
        let s = render(Format::Alto, &sample(), "a.png");
        assert!(s.contains("xmlns=\"http://www.loc.gov/standards/alto/ns-v4#\""));
        assert!(s.contains("<Page ID=\"P1\" PHYSICAL_IMG_NR=\"1\" WIDTH=\"400\" HEIGHT=\"300\">"));
        assert!(
            s.contains("<TextLine ID=\"L1\" HPOS=\"10\" VPOS=\"20\" WIDTH=\"100\" HEIGHT=\"30\">")
        );
        assert!(s.contains("CONTENT=\"合計 &lt;1,200円&gt; &amp; &quot;税込&quot;\""));
        assert!(s.contains("ROTATION=\"90\""));
    }

    #[test]
    fn csv_quotes_and_defuses_formulas() {
        let mut b = sample();
        b["lines"][0]["text"] = json!("=SUM(A1)");
        let s = render(Format::Csv, &b, "a.png");
        let rows: Vec<&str> = s.lines().collect();
        assert_eq!(rows[0], "file,index,text,confidence,vertical,x0,y0,x1,y1");
        assert_eq!(rows[1], "a.png,0,'=SUM(A1),0.9900,false,10,20,110,50");
        assert_eq!(
            rows[2],
            "a.png,1,\"合計 <1,200円> & \"\"税込\"\"\",0.7123,true,10.4,60,300,90"
        );
        assert!(!to_csv(&b, "a.png", false).starts_with("file,"));
    }

    #[test]
    fn rescale_maps_back_to_original() {
        let mut b = sample();
        rescale(&mut b, 2.0, 2.0, 800, 600);
        assert_eq!(b["lines"][0]["bbox"], json!([20.0, 40.0, 220.0, 100.0]));
        assert_eq!(b["blocks"][0]["bbox"], json!([0.0, 0.0, 2.0, 2.0]));
        assert_eq!(
            (b["width"].as_i64(), b["height"].as_i64()),
            (Some(800), Some(600))
        );
    }

    #[test]
    fn unescape_handles_numeric_refs() {
        assert_eq!(unescape("&#x3042;&#12354;&amp;&bogus;&"), "ああ&&bogus;&");
    }
}
