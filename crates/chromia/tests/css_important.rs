//! `!important` in a style sheet beats normal declarations, inline ones too,
//! for scripts and for the layout alike.

use chromia::Page;

const STYLES: &str = "<style>
    .d-none { display: none !important }
    #menu.open { display: block; color: green }
    .red { color: red !important; color: blue }
    .narrow { width: 10px !important }
    #wide { width: 300px }
</style>";

async fn eval(body: &str, script: &str) -> String {
    let html = format!("<!doctype html><head>{STYLES}</head><body>{body}</body>");
    let mut page = Page::from_html(&html, None).await.expect("page");
    page.evaluate(script).expect("script")
}

#[tokio::test(flavor = "current_thread")]
async fn it_beats_specificity() {
    let got = eval(
        "<div id=menu class='open d-none'>x</div>",
        "const m = document.getElementById('menu'); getComputedStyle(m).display + ' ' + m.offsetHeight",
    )
    .await;
    assert_eq!(got, "none 0");
}

#[tokio::test(flavor = "current_thread")]
async fn it_beats_inline_styles() {
    let got = eval(
        "<div id=wide class='red narrow' style='color: green; width: 200px'>x</div>",
        "const d = document.getElementById('wide'); getComputedStyle(d).color + ' ' + d.offsetWidth",
    )
    .await;
    assert_eq!(got, "red 10");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_important_beats_everything() {
    let got = eval(
        "<div id=d class='red d-none' style='color: green !important; color: blue; display: block !important'>x</div>",
        "const s = getComputedStyle(document.getElementById('d')); s.color + ' ' + s.display",
    )
    .await;
    assert_eq!(got, "green block");
}

#[tokio::test(flavor = "current_thread")]
async fn children_inherit_the_winner() {
    let got = eval(
        "<div class=red style='color: green'><b id=b>x</b></div>",
        "getComputedStyle(document.getElementById('b')).color",
    )
    .await;
    assert_eq!(got, "red");
}
