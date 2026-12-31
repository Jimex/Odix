//! What a reader shows of an entry when its views fail.

use crate::escape;
use crate::json::{self, Json};

/// The fields of an entry and their values, in an element that says what went wrong. Text that
/// isn't JSON is shown as it is.
pub fn plain_view(body: &str, error: &str) -> String {
    let mut out = String::from("<div class=\"odix-plain\" data-odix-error=\"");
    escape(error, &mut out);
    out.push_str("\">");
    match json::parse(body) {
        Ok(j) => put(&j, &mut out),
        Err(_) => {
            out.push_str("<pre>");
            escape(body, &mut out);
            out.push_str("</pre>");
        }
    }
    out.push_str("</div>");
    out
}

fn put(j: &Json, out: &mut String) {
    match j {
        Json::Null => {}
        Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Json::Number(n) => out.push_str(n),
        Json::String(s) => escape(s, out),
        Json::List(l) => {
            out.push_str("<ul>");
            for x in l {
                out.push_str("<li>");
                put(x, out);
                out.push_str("</li>");
            }
            out.push_str("</ul>");
        }
        Json::Object(o) => {
            out.push_str("<dl>");
            for (k, x) in o {
                out.push_str("<dt>");
                escape(k, out);
                out.push_str("</dt><dd>");
                put(x, out);
                out.push_str("</dd>");
            }
            out.push_str("</dl>");
        }
    }
}

#[test]
fn plain() {
    assert_eq!(
        plain_view(r#"{"a<":["x&y",1.10,null,true]}"#, "no \"b\""),
        "<div class=\"odix-plain\" data-odix-error=\"no &quot;b&quot;\"><dl><dt>a&lt;</dt><dd><ul><li>x&amp;y</li><li>1.10</li><li></li><li>true</li></ul></dd></dl></div>"
    );
    assert!(plain_view("{<b>", "x").contains("<pre>{&lt;b&gt;</pre>"));
}
