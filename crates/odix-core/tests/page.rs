//! Page assembly: slots, CSS order, the entries fragment and what stays apart. The content is made
//! up here, without a dictionary file, as an editor's unsaved entries would be.

use odix_core::{Extension, HostPage, LinkMap, PageContent, PageEntry, Part, Templates};

fn content() -> PageContent<'static> {
    PageContent {
        title: "Pets & Co".into(),
        templates: std::borrow::Cow::Owned(Templates {
            page_head: "<style>/*dict*/</style>".into(),
            body_header: "<main><h1>{{dict_title}}</h1>".into(),
            body_footer: "</main><!--{{headword}}-->".into(),
            entry_header: "<div id=\"{{anchor}}\" data-src=\"res://{{headword}}.png\">".into(),
            entry_footer: "</div>".into(),
        }),
        entries: vec![
            PageEntry { id: 3, headword: "a<b".into(), html: "<a href=\"entry://dog\">{{headword}}</a>".into() },
            PageEntry { id: 9, headword: "cat".into(), html: "<a href=\"res://cat.mp3\">play</a>".into() },
        ],
    }
}

/// An extension with its name in every slot.
fn everywhere(n: &str) -> Extension {
    let s = |slot: &str| format!("[{n} {slot}]");
    Extension {
        name: n.into(),
        head_base: s("head_base"),
        head_user: s("head_user"),
        head_override: s("head_override"),
        body_start: s("body_start"),
        entries_start: s("entries_start"),
        entry_start: s("entry_start {{entry_id}}"),
        entry_end: s("entry_end {{headword}}"),
        entries_end: s("entries_end"),
        body_end: s("body_end"),
    }
}

const EVENT: &str = "<script>document.addEventListener(\"DOMContentLoaded\",function(){document.dispatchEvent(new CustomEvent(\"odix:entries\",{detail:{ids:[3,9]}}));});</script>";

#[test]
fn a_page_without_a_host_is_the_dictionary_alone() {
    let want = format!(
        "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\"><style>/*dict*/</style></head><body>\n\
         <main><h1>Pets &amp; Co</h1>\n\
         <div id=\"e3\" data-src=\"res://a&lt;b.png\"><a href=\"entry://dog\">{{{{headword}}}}</a></div>\n\
         <div id=\"e9\" data-src=\"res://cat.png\"><a href=\"res://cat.mp3\">play</a></div>\n\
         </main><!--{{{{headword}}}}-->{EVENT}\n</body></html>"
    );
    assert_eq!(content().assemble(&HostPage::default()), want);
    // An extension that uses no slot adds nothing.
    let host = HostPage { extensions: vec![Extension { name: "idle".into(), ..Default::default() }], ..Default::default() };
    assert_eq!(content().assemble(&host), want);
}

#[test]
fn slots_are_filled_in_order() {
    let host = HostPage {
        html_attrs: [("lang".into(), "en".into())].into(),
        body_attrs: [("class".into(), "a\"b".into()), ("data-x".into(), "1".into())].into(),
        extensions: vec![everywhere("A"), everywhere("B")],
        ..Default::default()
    };
    let want = format!(
        "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">[A head_base][B head_base][A head_user][B head_user]\
         <style>/*dict*/</style>[A head_override][B head_override]</head><body class=\"a&quot;b\" data-x=\"1\">\n\
         [A body_start][B body_start]<main><h1>Pets &amp; Co</h1>\n[A entries_start][B entries_start]\
         [A entry_start 3][B entry_start 3]<div id=\"e3\" data-src=\"res://a&lt;b.png\"><a href=\"entry://dog\">{{{{headword}}}}</a></div>[A entry_end a&lt;b][B entry_end a&lt;b]\n\
         [A entry_start 9][B entry_start 9]<div id=\"e9\" data-src=\"res://cat.png\"><a href=\"res://cat.mp3\">play</a></div>[A entry_end cat][B entry_end cat]\
         [A entries_end][B entries_end]\n</main><!--{{{{headword}}}}-->[A body_end][B body_end]{EVENT}\n</body></html>"
    );
    assert_eq!(content().assemble(&host), want);
}

/// The CSS layers of a page, in the order the browser reads them: at equal specificity the last wins.
fn layers(html: &str) -> Vec<&str> {
    html.split("/*").skip(1).filter_map(|s| s.split("*/").next()).collect()
}

fn css(slot: fn(&mut Extension) -> &mut String, layer: &str) -> Extension {
    let mut x = Extension::default();
    *slot(&mut x) = format!("<style>/*{layer}*/</style>");
    x
}

/// DictTango's order, which must not change: its base, the user's CSS, its dark mode, and then the
/// dictionary, which today is `odix_entries_html` in the body of the application's page.
#[test]
fn css_order_of_dicttango_is_kept() {
    let c = content();
    let host = HostPage::default();
    let shell = |in_head: &str, in_body: &str| {
        format!("<html><head><style>/*base*/</style><style>/*user*/ /*dark*/</style>{in_head}</head><body>{in_body}</body></html>")
    };
    let head = c.part(Part::PageHead, &host);
    let today = shell("", &format!("{head}\n{}", c.entries_fragment(&host)));
    assert_eq!(layers(&today), ["base", "user", "dark", "dict"]);

    let pieces = shell(&head, &c.entries_fragment(&host));
    assert_eq!(layers(&pieces), layers(&today));

    // The order of the slots decides, not that of the extensions.
    let page = HostPage {
        extensions: vec![css(|x| &mut x.head_user, "user"), css(|x| &mut x.head_user, "dark"), css(|x| &mut x.head_base, "base")],
        ..Default::default()
    };
    assert_eq!(layers(&c.assemble(&page)), layers(&today));
}

#[test]
fn only_an_override_comes_after_the_dictionary() {
    let page = HostPage {
        extensions: vec![css(|x| &mut x.head_override, "override"), css(|x| &mut x.head_user, "user"), css(|x| &mut x.head_base, "base")],
        ..Default::default()
    };
    assert_eq!(layers(&content().assemble(&page)), ["base", "user", "dict", "override"]);
}

fn app_links() -> LinkMap {
    LinkMap { resource: Some("".into()), sound: Some("sound://".into()), entry: Some("entry://item/".into()) }
}

/// A finished fragment goes into the page as it is: nothing in it is mapped, filled in or wrapped again.
#[test]
fn a_finished_fragment_is_not_processed_again() {
    let c = content();
    let host = HostPage { links: app_links(), extensions: vec![everywhere("A")], ..Default::default() };
    let fragment = c.entries_fragment(&host);
    assert_eq!(
        fragment,
        "[A entry_start 3]<div id=\"e3\" data-src=\"a&lt;b.png\"><a href=\"entry://item/dog\">{{headword}}</a></div>[A entry_end a&lt;b]\n\
         [A entry_start 9]<div id=\"e9\" data-src=\"cat.png\"><a href=\"sound://cat.mp3\">play</a></div>[A entry_end cat]"
    );
    assert_eq!(c.assemble_around(&fragment, Some(&[3, 9]), &host), c.assemble(&host));

    let edited = "res://x entry://y {{headword}} {{dict_title}}";
    let page = c.assemble_around(edited, Some(&[3, 9]), &host);
    assert!(page.contains(&format!("[A entries_start]{edited}[A entries_end]")), "{page}");
    assert!(!page.contains("[A entry_start"), "{page}");
}

/// Host text is not mapped or filled in like the dictionary's, and the dictionary's parts can be
/// had without it.
#[test]
fn host_and_dictionary_stay_apart() {
    let c = content();
    let own = "<a href=\"entry://{{dict_title}}\">res://own.js</a>";
    let host = HostPage {
        links: app_links(),
        extensions: vec![Extension { head_base: own.into(), entry_start: "res://own.js {{x}}".into(), body_end: own.into(), ..Default::default() }],
        ..Default::default()
    };
    let page = c.assemble(&host);
    assert_eq!(page.matches(own).count(), 2, "{page}");
    assert_eq!(page.matches("res://own.js {{x}}").count(), 2, "{page}");
    assert_eq!(c.part(Part::PageHead, &host), "<style>/*dict*/</style>");
    assert_eq!(c.part(Part::BodyHeader, &host), "<main><h1>Pets &amp; Co</h1>");
    assert_eq!(c.part(Part::BodyFooter, &host), "</main><!--{{headword}}-->");
}

#[test]
fn host_page_json() {
    let host = HostPage { links: app_links(), extensions: vec![everywhere("A")], ..Default::default() };
    assert_eq!(HostPage::from_json(&serde_json::to_string(&host).unwrap()).unwrap(), host);
    assert_eq!(HostPage::from_json("{}").unwrap(), HostPage::default());
    let bare = HostPage::from_json(r#"{"links":{"resource":"","sound":null},"extensions":[{"body_end":"x"}]}"#).unwrap();
    assert_eq!((bare.links.resource.as_deref(), bare.links.sound, bare.links.entry), (Some(""), None, None));
    let e = HostPage::from_json(r#"{"extensions":[{"head_strat":"x"}]}"#).unwrap_err().to_string();
    assert!(e.contains("head_strat") && e.contains("head_base"), "{e}");
}
