//! The user-agent style sheet: default presentation of HTML elements (after
//! the HTML standard's "Rendering" section, reduced to supported properties).

pub const UA_CSS: &str = r#"
html, address, blockquote, body, center, dialog, div, figure, figcaption, footer, form,
header, hr, legend, listing, main, p, plaintext, pre, search, xmp, article, aside, h1, h2,
h3, h4, h5, h6, hgroup, nav, section, dir, dd, dl, dt, menu, ol, ul, fieldset, details,
summary, optgroup { display: block; }
head, script, style, title, meta, link, base, template, noscript, datalist, param, area,
map, noembed, noframes, rp, [hidden], input[type=hidden], dialog:not([open]) { display: none; }
li { display: list-item; }
table { display: table; border-spacing: 2px; border-collapse: separate; box-sizing: border-box; }
caption { display: table-caption; text-align: center; }
colgroup { display: table-column-group; }
col { display: table-column; }
thead { display: table-header-group; vertical-align: middle; }
tbody { display: table-row-group; vertical-align: middle; }
tfoot { display: table-footer-group; vertical-align: middle; }
tr { display: table-row; vertical-align: inherit; }
td, th { display: table-cell; vertical-align: inherit; padding: 1px; }
th { font-weight: bold; text-align: center; }
table > tr, thead > tr, tbody > tr, tfoot > tr { vertical-align: middle; }
body { margin: 8px; }
p, blockquote, figure, dl, listing, plaintext, pre, xmp { margin-top: 1em; margin-bottom: 1em; }
blockquote, figure { margin-left: 40px; margin-right: 40px; }
dd { margin-left: 40px; }
h1 { font-size: 2em; margin-top: 0.67em; margin-bottom: 0.67em; font-weight: bold; }
h2 { font-size: 1.5em; margin-top: 0.83em; margin-bottom: 0.83em; font-weight: bold; }
h3 { font-size: 1.17em; margin-top: 1em; margin-bottom: 1em; font-weight: bold; }
h4 { font-size: 1em; margin-top: 1.33em; margin-bottom: 1.33em; font-weight: bold; }
h5 { font-size: 0.83em; margin-top: 1.67em; margin-bottom: 1.67em; font-weight: bold; }
h6 { font-size: 0.67em; margin-top: 2.33em; margin-bottom: 2.33em; font-weight: bold; }
dir, menu, ol, ul { margin-top: 1em; margin-bottom: 1em; padding-left: 40px; }
ol { list-style-type: decimal; }
ul, menu, dir { list-style-type: disc; }
ul ul, ol ul, ul menu, ol menu { list-style-type: circle; }
ul ul ul, ul ol ul, ol ul ul, ol ol ul { list-style-type: square; }
ol ol, ol ul, ul ol, ul ul, menu ol, menu ul { margin-top: 0; margin-bottom: 0; }
address, cite, dfn, em, i, var { font-style: italic; }
b, strong, dt { font-weight: bold; }
code, kbd, pre, samp, tt, xmp, plaintext, listing { font-family: monospace; }
pre, xmp, plaintext, listing { white-space: pre; }
textarea { white-space: pre-wrap; }
big { font-size: larger; }
small, sub, sup { font-size: smaller; }
sub { vertical-align: sub; }
sup { vertical-align: super; }
s, strike, del { text-decoration: line-through; }
u, ins { text-decoration: underline; }
mark { background-color: yellow; color: black; }
center { text-align: center; }
nobr { white-space: nowrap; }
a:link, a:any-link { color: #0000ee; text-decoration: underline; }
hr { color: gray; border-style: inset; border-width: 1px; margin-top: 0.5em; margin-bottom: 0.5em; margin-left: auto; margin-right: auto; }
fieldset { margin-left: 2px; margin-right: 2px; border: 2px groove #c0c0c0; padding: 0.35em 0.75em 0.625em; }
legend { padding-left: 2px; padding-right: 2px; }
input, select, button, textarea { display: inline-block; font-size: 13.33px; border: 1px solid #767676; padding: 1px 2px; }
button, input[type=submit], input[type=button], input[type=reset] { background-color: #efefef; padding: 1px 6px; }
input, textarea { background-color: white; }
iframe { border: 2px inset; }
ruby { display: inline; }
rt { font-size: 50%; }
"#;
