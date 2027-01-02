use super::*;

/// Elements that are shown, folded away, hidden or put elsewhere, and rules that look
/// at the ancestors, the parent and the siblings of an element.
const PAGE: &str = r#"<!doctype html>
<style>
  main p { text-transform: uppercase }
  .list > li:nth-child(2) { white-space: pre }
  .off { display: none }
  .off.on, .row { display: flex }
  .row > * + .late { visibility: hidden }
  .row > *, .list > * { text-transform: capitalize }
  section:not(.plain) b { display: block }
</style>
<main>
  <p>one <b>two</b></p>
  <ul class="list"><li>a  a</li><li>b  <i>b</i></li><li class="off">c <u>c</u></li></ul>
  <section><b>x</b><b>y</b><div class="row"><i>r</i><i class="late">s <s>t</s></i></div></section>
  <section class="plain"><b>x</b><b>y</b><div class="off on"><i>u</i><i>v</i></div></section>
  <details><summary>more <b>here</b></summary><p>folded <i>away</i></p></details>
  <details open><summary>less</summary><p>open <i>now</i></p></details>
  <div hidden="until-found"><p>searched <i>for</i></p></div>
  <select><option>menu</option><option>entry</option></select>
  <table><tr><td>1</td><td>2</td></tr><tr><td>3</td><td><b>4</b></td></tr></table>
  <article>
    <template shadowrootmode="open">
      <style>div { display: none } slot[name=b] { white-space: pre }</style>
      <header>head <slot name="b">none</slot></header>
      <div><slot name="hidden"></slot></div>
      <footer><slot><em>nothing</em></slot></footer>
    </template>
    <p slot="b">in  b <i>!</i></p><p slot="hidden">not <i>seen</i></p>text <p>at the <i>end</i></p>
  </article>
  <aside><template shadowrootmode="open"><slot><em>nothing <i>there</i></em></slot></template></aside>
</main>"#;

/// What is known of the ancestors of one element must not change the text of another.
#[tokio::test]
async fn elements_have_the_same_text_in_every_order() {
    let mut page = Page::from_html(PAGE, None).await.unwrap();
    page.event_loop().runtime_mut().with_scope(|scope| {
        let op_state = JsRuntime::op_state_from(scope);
        let in_order: Vec<u32> = {
            let op_state = op_state.borrow();
            let dom = &op_state.borrow::<DomState>().dom;
            let elements = dom.shadow_including(NodeId::DOCUMENT);
            let elements = elements.filter(|node| node.as_element().is_some());
            elements.map(|node| node.id.to_raw()).collect()
        };
        assert!(in_order.len() > 60, "{}", in_order.len());
        let text_of = |node: &u32| element_texts(scope, &[*node]).pop().unwrap().unwrap();
        let alone: Vec<String> = in_order.iter().map(text_of).collect();
        assert!(alone.iter().any(|text| text == "ONE TWO"), "{alone:?}");

        // Steps of a length that shares no factor with the number of elements reach
        // all of them.
        let count = in_order.len();
        let steps = (1..count).filter(|step| gcd(*step, count) == 1);
        for step in steps {
            let order: Vec<usize> = (0..count).map(|i| i * step % count).collect();
            let nodes: Vec<u32> = order.iter().map(|i| in_order[*i]).collect();
            let texts = element_texts(scope, &nodes);
            assert_eq!(texts.len(), count);
            for (i, text) in order.into_iter().zip(texts) {
                assert_eq!(text.as_ref(), Some(&alone[i]), "{i}, with steps of {step}");
            }
        }
    });
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}
