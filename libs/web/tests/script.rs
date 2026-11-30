//! Scripts against the DOM: what pages do, and what hostile pages cannot.

use web::{Limits, ScriptHost, parse_html};

fn page(html: &str) -> ScriptHost {
    let doc = parse_html(html, &Limits::default());
    let mut h = ScriptHost::new(doc, "http://example.test/dir/page.html?q=1#top", (800, 600), 1_000_000.0);
    h.run_scripts(&mut |u| if u.ends_with("lib.js") { Some(String::from("window.fromLib = 'lib ok';")) } else { None });
    h
}

fn eval(h: &mut ScriptHost, src: &str) -> String {
    match h.it.run(src) {
        Ok(v) => h.it.to_display_string(&v),
        Err(e) => format!("!{}", h.it.describe_error(&e)),
    }
}

fn body_html(h: &mut ScriptHost) -> String {
    eval(h, "document.body.innerHTML")
}

#[test]
fn scripts_change_the_page() {
    let mut h = page(
        r#"<html><head><title>T</title></head><body>
        <h1 id="t">Old</h1><ul id="list"><li class="a">one</li></ul><p class="x y">p</p>
        <script>
          document.getElementById('t').textContent = 'สวัสดี';
          const li = document.createElement('li');
          li.className = 'b';
          li.appendChild(document.createTextNode('two'));
          document.getElementById('list').appendChild(li);
          document.querySelector('p.x').classList.add('z');
          document.querySelector('p').classList.remove('y');
          document.querySelector('p').setAttribute('data-n', '5');
          document.title = 'New title';
          document.querySelector('h1').style.color = 'red';
          document.querySelector('h1').style.backgroundColor = '#fff';
        </script></body></html>"#,
    );
    assert!(h.take_dirty());
    assert_eq!(eval(&mut h, "document.getElementById('t').textContent"), "สวัสดี");
    assert_eq!(eval(&mut h, "[...document.querySelectorAll('#list li')].map(e => e.textContent + '.' + e.className).join()"), "one.a,two.b");
    assert_eq!(eval(&mut h, "document.querySelector('p').className"), "x z");
    assert_eq!(eval(&mut h, "document.querySelector('p').dataset.n"), "5");
    assert_eq!(h.doc().title().unwrap(), "New title");
    // The style object was written back to the attribute after the script.
    assert_eq!(h.doc().attr(h.doc().find("h1").unwrap(), "style"), Some("color: red; background-color: #fff;"));
    assert_eq!(eval(&mut h, "document.getElementById('t') === document.querySelector('h1')"), "true");
    assert_eq!(eval(&mut h, "document.body.children.length"), "4");
    assert_eq!(eval(&mut h, "document.querySelector('li').parentNode.id + document.querySelector('li').nextElementSibling.textContent"), "listtwo");
    assert_eq!(eval(&mut h, "document.querySelector('.b').closest('ul').tagName"), "UL");
    assert_eq!(eval(&mut h, "document.querySelector('li').matches('#list > .a')"), "true");
    assert_eq!(eval(&mut h, "document.getElementsByTagName('li').length + document.getElementsByClassName('x z').length"), "3");
}

#[test]
fn inner_html_and_tree_changes() {
    let mut h = page("<body><div id=d>x</div></body>");
    eval(&mut h, "document.getElementById('d').innerHTML = '<b>bold</b> and <i class=\"q\">it</i>'");
    assert_eq!(eval(&mut h, "document.getElementById('d').innerHTML"), "<b>bold</b> and <i class=\"q\">it</i>");
    assert_eq!(eval(&mut h, "document.querySelector('#d i').className"), "q");
    eval(&mut h, "const d = document.getElementById('d'); d.prepend('start '); d.append(' end'); d.querySelector('b').remove();");
    assert_eq!(eval(&mut h, "document.getElementById('d').textContent"), "start  and it end");
    eval(&mut h, "const c = document.getElementById('d').cloneNode(true); c.id = 'copy'; document.body.appendChild(c)");
    assert_eq!(eval(&mut h, "document.querySelectorAll('i.q').length"), "2");
    // A node cannot be inserted into itself.
    assert!(eval(&mut h, "const d = document.getElementById('d'); d.appendChild(d)").starts_with("!TypeError"));
    assert!(eval(&mut h, "document.body.removeChild(document.createElement('p'))").starts_with("!TypeError"));
    assert!(eval(&mut h, "document.querySelector('[[[')").starts_with("!SyntaxError"));
    assert!(eval(&mut h, "document.createElement('bad name')").starts_with("!TypeError"));
    assert!(eval(&mut h, "document.body.setAttribute('a b', 1)").starts_with("!TypeError"));
    // Scripts inserted with innerHTML do not run (as in browsers).
    eval(&mut h, "document.body.innerHTML += '<script>window.ran = 1</script>'");
    assert_eq!(eval(&mut h, "typeof window.ran"), "undefined");
}

#[test]
fn events_bubble_and_handlers_run() {
    let mut h = page(
        r#"<body><div id="outer"><button id="b" onclick="log.push('attr:' + event.type)">Go</button></div>
        <a id="link" href="/x">x</a>
        <script>
          var log = [];
          document.getElementById('b').addEventListener('click', e => log.push('btn:' + e.target.id));
          document.getElementById('outer').addEventListener('click', e => log.push('outer:' + e.currentTarget.id));
          document.addEventListener('click', () => log.push('doc'));
          window.addEventListener('click', () => log.push('win'));
          document.getElementById('link').onclick = e => { e.preventDefault(); log.push('link'); };
          const once = () => log.push('once');
          document.getElementById('b').addEventListener('click', once, {once: true});
          document.addEventListener('DOMContentLoaded', () => log.push('ready'));
          window.addEventListener('load', () => log.push('load'));
        </script></body>"#,
    );
    assert_eq!(eval(&mut h, "log.join()"), "ready,load");
    eval(&mut h, "log.length = 0");
    let b = h.doc().descendants(0).find(|&n| h.doc().attr(n, "id") == Some("b")).unwrap();
    assert!(!h.dispatch(b, "click", None));
    assert_eq!(eval(&mut h, "log.join()"), "btn:b,once,attr:click,outer:outer,doc,win");
    eval(&mut h, "log.length = 0");
    h.dispatch(b, "click", None);
    assert_eq!(eval(&mut h, "log.join()"), "btn:b,attr:click,outer:outer,doc,win");
    // preventDefault is reported (the browser then does not follow the link).
    let a = h.doc().find("a").unwrap();
    assert!(h.dispatch(a, "click", None));
    // stopPropagation ends the bubbling.
    eval(&mut h, "log.length = 0; document.getElementById('outer').addEventListener('click', e => e.stopPropagation())");
    h.dispatch(b, "click", None);
    assert_eq!(eval(&mut h, "log.join()"), "btn:b,attr:click,outer:outer");
    // removeEventListener.
    eval(&mut h, "log.length = 0; const f = () => log.push('f'); document.body.addEventListener('x', f); document.body.removeEventListener('x', f)");
    let body = h.doc().body().unwrap();
    h.dispatch(body, "x", None);
    assert_eq!(eval(&mut h, "log.join()"), "");
    // element.click() runs the listeners.
    eval(&mut h, "log.length = 0; document.getElementById('b').click()");
    assert!(eval(&mut h, "log.join()").starts_with("btn:b"));
    // A throwing listener does not stop the others; the error is logged.
    eval(
        &mut h,
        "log.length = 0; document.body.addEventListener('y', () => { throw new Error('bad') }); document.body.addEventListener('y', () => log.push('second'))",
    );
    h.dispatch(body, "y", None);
    assert_eq!(eval(&mut h, "log.join()"), "second");
    assert!(h.take_console().iter().any(|l| l.contains("Error: bad")));
}

#[test]
fn timers_storage_location_alerts() {
    let mut h = page(
        r#"<body><p id="c">0</p><script src="lib.js"></script><script src="missing.js"></script>
        <script type="module">window.mod = 1</script><script type="application/json">{"no": 1}</script>
        <script>
          let n = 0;
          const t = setInterval(() => { document.getElementById('c').textContent = ++n; if (n == 3) clearInterval(t) }, 100);
          localStorage.setItem('k', 'v');
          alert('hello ' + location.hostname + location.pathname + location.search + location.hash);
          console.log('loaded', navigator.userAgent.includes('Ochre'));
        </script></body>"#,
    );
    assert_eq!(eval(&mut h, "window.fromLib"), "lib ok");
    assert_eq!(eval(&mut h, "typeof window.mod"), "undefined");
    let console = h.take_console();
    assert!(console.iter().any(|l| l.contains("could not load script missing.js")), "{console:?}");
    assert!(console.iter().any(|l| l == "loaded true"), "{console:?}");
    assert_eq!(h.dom().alerts, ["hello example.test/dir/page.html?q=1#top"]);
    h.take_dirty();
    for t in 1..=5 {
        h.tick(1_000_000.0 + t as f64 * 100.0);
    }
    assert!(h.take_dirty());
    assert_eq!(eval(&mut h, "document.getElementById('c').textContent"), "3");
    assert!(h.next_timer().is_none());
    assert_eq!(eval(&mut h, "localStorage.getItem('k') + localStorage.length + localStorage.getItem('none')"), "v1null");
    assert!(eval(&mut h, "localStorage.setItem('big', 'x'.repeat(2e6))").contains("QuotaExceeded"));
    eval(&mut h, "location.href = '/next.html'");
    assert_eq!(h.dom().navigate.as_deref(), Some("/next.html"));
}

#[test]
fn hostile_pages_are_contained() {
    // An endless script is stopped; later scripts still run; the page stays usable.
    let mut h = page("<body><p id=p>x</p><script>while (true) {}</script><script>document.getElementById('p').textContent = 'after'</script></body>");
    assert_eq!(eval(&mut h, "document.getElementById('p').textContent"), "after");
    assert!(h.take_console().iter().any(|l| l.contains("took too long")));
    // An endless timer is stopped and not run again.
    let mut h = page("<body><script>setInterval(() => { while (true) {} }, 10)</script></body>");
    h.tick(1_000_100.0);
    assert!(h.next_timer().is_none());
    // Unbounded node creation is refused.
    let mut h = page("<body></body>");
    let r = eval(&mut h, "try { for (;;) document.body.appendChild(document.createElement('div')) } catch (e) { e.name }");
    assert_eq!(r, "RangeError");
    // Deep innerHTML nesting is cut at the parser's limits, not a crash.
    let mut h = page("<body><div id=d></div></body>");
    let r = eval(&mut h, "document.getElementById('d').innerHTML = '<div>'.repeat(5000); 'ok'");
    assert_eq!(r, "ok");
    // Listeners are capped.
    let mut h = page("<body></body>");
    let r = eval(&mut h, "try { for (let i = 0; ; i++) document.body.addEventListener('click', () => i) } catch (e) { e.name }");
    assert_eq!(r, "RangeError");
    // Garbage collection keeps wrappers and listeners working.
    let mut h = page(
        "<body><button id=b>b</button><script>var hits = 0; document.getElementById('b').addEventListener('click', () => hits++); for (let i = 0; i < 5000; i++) ({a: [i]})</script></body>",
    );
    let before = h.it.live_objects();
    h.collect();
    assert!(h.it.live_objects() < before);
    let b = h.doc().find("button").unwrap();
    h.dispatch(b, "click", None);
    assert_eq!(eval(&mut h, "hits + (document.getElementById('b') === document.querySelector('button'))"), "2");
}

#[test]
fn link_properties_reflect_to_attributes() {
    let mut h = page(
        r#"<html><head></head><body><script>
          var l = document.createElement('link');
          l.rel = 'stylesheet';
          l.href = '/s.css';
          document.head.appendChild(l);
        </script></body></html>"#,
    );
    assert_eq!(eval(&mut h, "document.querySelector('link').getAttribute('rel')"), "stylesheet");
    assert_eq!(h.doc().stylesheet_links(), vec!["/s.css".to_string()]);
}
