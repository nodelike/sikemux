#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::string_slice)]

use serde_json::{json, Value};
use sikemux_markdown::{parse, MarkdownOptions};

const CHAT: MarkdownOptions = MarkdownOptions {
    gfm: true,
    html_as_text: false,
    file_links: true,
    html_images: false,
    html_layout: false,
    references: false,
    file_paths: false,
    math: false,
};

fn blocks(text: &str, options: MarkdownOptions) -> Value {
    serde_json::to_value(parse(text, options, 0)).unwrap()
}

fn chat(text: &str) -> Value {
    blocks(text, CHAT)
}

#[test]
fn a_table_keeps_its_alignment_and_pads_short_rows() {
    let text = "| File | Lines | Status |\n| :-- | --: | :-: |\n| `a.rs` | +3 |\n| b.rs | +1 | done | extra |\n| `a \\| b` | 0 | x |";
    assert_eq!(
        chat(text),
        json!([{
            "t": "table",
            "align": ["left", "right", "center"],
            "head": [["File"], ["Lines"], ["Status"]],
            "rows": [
                [[{"t": "code", "v": "a.rs"}], ["+3"], []],
                [["b.rs"], ["+1"], ["done"]],
                [[{"t": "code", "v": "a | b"}], ["0"], ["x"]],
            ],
        }])
    );
}

#[test]
fn a_table_without_column_labels_has_no_head() {
    let text = "|  |  |\n|--|--|\n| a | b |";
    assert_eq!(
        chat(text),
        json!([{"t": "table", "align": [null, null], "rows": [[["a"], ["b"]]]}])
    );
}

#[test]
fn nested_lists_stay_tight_and_loose_as_written() {
    let text = "1. **Quoting.** first\n   - cap it\n   - reset it\n\n     > quoted\n2. second";
    assert_eq!(
        chat(text),
        json!([{"t": "ol", "c": [
            {"t": "li", "c": [
                {"t": "strong", "c": ["Quoting."]},
                " first",
                {"t": "ul", "c": [
                    {"t": "li", "c": [{"t": "p", "c": ["cap it"]}]},
                    {"t": "li", "c": [{"t": "p", "c": ["reset it"]}, {"t": "quote", "c": [{"t": "p", "c": ["quoted"]}]}]},
                ]},
            ]},
            {"t": "li", "c": ["second"]},
        ]}])
    );
}

#[test]
fn task_items_carry_their_state() {
    let text = "- [x] builds on macOS\n- [ ] builds on Linux\n  - [ ] with `--no-default-features`\n- plain";
    assert_eq!(
        chat(text),
        json!([{"t": "ul", "c": [
            {"t": "li", "checked": true, "c": ["builds on macOS"]},
            {"t": "li", "checked": false, "c": ["builds on Linux", {"t": "ul", "c": [
                {"t": "li", "checked": false, "c": ["with ", {"t": "code", "v": "--no-default-features"}]},
            ]}]},
            {"t": "li", "c": ["plain"]},
        ]}])
    );
}

#[test]
fn an_ordered_list_says_where_it_starts_only_when_not_at_one() {
    assert_eq!(
        chat("1. a\n2. b"),
        json!([{"t": "ol", "c": [{"t": "li", "c": ["a"]}, {"t": "li", "c": ["b"]}]}])
    );
    assert_eq!(
        chat("3. c"),
        json!([{"t": "ol", "start": 3, "c": [{"t": "li", "c": ["c"]}]}])
    );
}

#[test]
fn a_fence_names_its_language_and_the_file_it_shows() {
    assert_eq!(
        chat("```ts\nconst a = 1;\n```"),
        json!([{"t": "pre", "lang": "ts", "v": "const a = 1;\n"}])
    );
    assert_eq!(
        chat("```ts:src/a.ts\nconst a = 1;\n```"),
        json!([{"t": "pre", "lang": "ts", "name": "src/a.ts", "v": "const a = 1;\n"}])
    );
    assert_eq!(
        chat("```src/a.ts\nconst a = 1;\n```"),
        json!([{"t": "pre", "lang": "ts", "name": "src/a.ts", "v": "const a = 1;\n"}])
    );
    assert_eq!(
        chat("```ts title=\"a.ts\"\nconst a = 1;\n```"),
        json!([{"t": "pre", "lang": "ts", "name": "a.ts", "v": "const a = 1;\n"}])
    );
    assert_eq!(chat("```\n```"), json!([]));
    assert_eq!(chat("```sh\n  \n```"), json!([]));
    assert_eq!(
        chat("    indented\n    code"),
        json!([{"t": "pre", "v": "indented\ncode\n"}])
    );
}

#[test]
fn a_fence_still_being_written_holds_the_rest_of_the_message() {
    let text =
        "Here is the fix:\n\n```rust\nfn main() {\n    println!(\"hi\");\n\n## not a heading";
    assert_eq!(
        chat(text),
        json!([
            {"t": "p", "c": ["Here is the fix:"]},
            {"t": "pre", "lang": "rust", "v": "fn main() {\n    println!(\"hi\");\n\n## not a heading\n"},
        ])
    );
    assert_eq!(chat("text\n\n```ts"), json!([{"t": "p", "c": ["text"]}]));
}

#[test]
fn a_fence_opened_on_a_list_item_holds_the_code_written_at_the_margin() {
    let text = "1. `sikemux 0.6.2-nightly.425`\n2. Status:\n```\n  Core      running, pid 3404236, version 0.6.2-nightly.425\n  At boot   yes, from /home/nodelike/.config/systemd/user/com.nodelike.sikemux.core.service\n  Account   user_3KEBrJ9hrGHNOEhyFWWIVQo2hUj, connected\n  Devices   6 paired, 1 connected, 0 waiting; remote access on\n```\n3. `3404236`. `readlink /proc/3404236/exe` printed nothing, so the exe path couldn't be read. Start time: `Thu Nov 19 10:41:08 2026`.\n4. ```\nUnit sikemux-core-swap.timer could not be found.\nUnit sikemux-core-swap.service could not be found.\n```";
    let blocks = chat(text);
    assert_eq!(blocks.as_array().unwrap().len(), 3);
    assert_eq!(
        blocks[2],
        json!({"t": "ol", "start": 3, "c": [
            {"t": "li", "c": [
                {"t": "code", "v": "3404236"},
                ". ",
                {"t": "code", "v": "readlink /proc/3404236/exe"},
                " printed nothing, so the exe path couldn't be read. Start time: ",
                {"t": "code", "v": "Thu Nov 19 10:41:08 2026"},
                ".",
            ]},
            {"t": "li", "c": [{"t": "pre", "v": "Unit sikemux-core-swap.timer could not be found.\nUnit sikemux-core-swap.service could not be found.\n"}]},
        ]})
    );
    assert_eq!(
        chat("- Run:\n  ```sh\nmake\n  make install\n  ```\n- done"),
        json!([{"t": "ul", "c": [
            {"t": "li", "c": ["Run:", {"t": "pre", "lang": "sh", "v": "make\n  make install\n"}]},
            {"t": "li", "c": ["done"]},
        ]}])
    );
}

#[test]
fn a_masked_address_is_not_a_link() {
    assert_eq!(
        chat("edo•••a@gmail.com is out of usage"),
        json!([{"t": "p", "c": ["edo•••a@gmail.com is out of usage"]}])
    );
}

#[test]
fn bare_addresses_become_links_without_the_punctuation_after_them() {
    assert_eq!(
        chat("See https://a.dev/x?y=1. Or www.b.dev, (see https://en.wikipedia.org/wiki/Foo_(bar)) and dev@example.com! http://localhost:3000/a"),
        json!([{"t": "p", "c": [
            "See ",
            {"t": "a", "href": "https://a.dev/x?y=1", "c": ["https://a.dev/x?y=1"]},
            ". Or ",
            {"t": "a", "href": "http://www.b.dev", "c": ["www.b.dev"]},
            ", (see ",
            {"t": "a", "href": "https://en.wikipedia.org/wiki/Foo_(bar)", "c": ["https://en.wikipedia.org/wiki/Foo_(bar)"]},
            ") and ",
            {"t": "a", "href": "mailto:dev@example.com", "c": ["dev@example.com"]},
            "! ",
            {"t": "a", "href": "http://localhost:3000/a", "c": ["http://localhost:3000/a"]},
        ]}])
    );
}

#[test]
fn a_quoted_address_is_still_found() {
    assert_eq!(
        chat("\"www.a.dev\""),
        json!([{"t": "p", "c": ["\"", {"t": "a", "href": "http://www.a.dev", "c": ["www.a.dev"]}, "\""]}])
    );
}

#[test]
fn addresses_are_left_alone_where_they_cannot_be_links() {
    assert_eq!(
        chat("xhttps://a.dev a/b@c.dev v1@2.0 `https://a.dev` [https://a.dev](https://b.dev)"),
        json!([{"t": "p", "c": [
            "xhttps://a.dev a/b@c.dev v1@2.0 ",
            {"t": "code", "v": "https://a.dev"},
            " ",
            {"t": "a", "href": "https://b.dev", "c": ["https://a.dev"]},
        ]}])
    );
}

#[test]
fn links_that_could_run_code_are_emptied() {
    assert_eq!(
        chat("[x](javascript:alert(1)) ![p](data:image/png;base64,AA) <mailto:a@b.dev> <c@d.dev>"),
        json!([{"t": "p", "c": [
            {"t": "a", "href": "", "c": ["x"]},
            " ",
            {"t": "img", "src": "", "alt": "p"},
            " ",
            {"t": "a", "href": "mailto:a@b.dev", "c": ["mailto:a@b.dev"]},
            " ",
            {"t": "a", "href": "mailto:c@d.dev", "c": ["c@d.dev"]},
        ]}])
    );
}

#[test]
fn local_file_links_survive_only_in_the_chat() {
    let text = "[shot](file:///Users/me/a.png)";
    assert_eq!(chat(text)[0]["c"][0]["href"], "file:///Users/me/a.png");
    let preview = MarkdownOptions {
        gfm: true,
        ..MarkdownOptions::default()
    };
    assert_eq!(blocks(text, preview)[0]["c"][0]["href"], "");
}

#[test]
fn markup_is_dropped_unless_it_was_typed() {
    let text = "a <b>bold</b> c\n\n<div>\nblock\n</div>";
    assert_eq!(chat(text), json!([{"t": "p", "c": ["a bold c"]}]));
    let typed = MarkdownOptions {
        html_as_text: true,
        ..CHAT
    };
    assert_eq!(
        blocks(text, typed),
        json!([
            {"t": "p", "c": ["a ", "<b>", "bold", "</b>", " c"]},
            {"t": "p", "c": ["<div>\nblock\n</div>"]},
        ])
    );
}

#[test]
fn an_uploaded_picture_survives_when_asked_for() {
    let text = "<img width=\"92\" alt=\"A shot\" src=\"https://github.com/user-attachments/assets/1\" />\r\n\r\nUse theme colours, <img src='https://a.dev/2.png'> here.";
    let prose = MarkdownOptions {
        html_images: true,
        ..CHAT
    };
    assert_eq!(
        blocks(text, prose),
        json!([
            {"t": "p", "c": [{"t": "img", "src": "https://github.com/user-attachments/assets/1", "alt": "A shot", "width": 92}]},
            {"t": "p", "c": ["Use theme colours, ", {"t": "img", "src": "https://a.dev/2.png", "alt": ""}, " here."]},
        ])
    );
    assert_eq!(
        chat(text),
        json!([{"t": "p", "c": ["Use theme colours,  here."]}])
    );
}

#[test]
fn a_picture_in_markup_keeps_to_safe_addresses() {
    let prose = MarkdownOptions {
        html_images: true,
        ..CHAT
    };
    assert_eq!(
        blocks("<img src=\"javascript:alert(1)\" alt=\"x\">", prose),
        json!([])
    );
}

#[test]
fn picture_sources_and_pixel_dimensions_survive() {
    let readme = MarkdownOptions {
        html_images: true,
        html_layout: true,
        ..CHAT
    };
    let text = concat!(
        "<picture>\n",
        "  <source media=\"(prefers-color-scheme: dark)\" srcset=\"brand/lockup-white.svg\">\n",
        "  <img alt=\"Sikemux\" src=\"brand/lockup-black.svg\" width=\"240\">\n",
        "</picture>\n\n",
        "<p align=\"center\">\n",
        "  <img src=\"a.svg\" width=\"32\" height=\"32\" alt=\"A\">\n",
        "  <picture><source media=\"(prefers-color-scheme: dark)\" srcset=\"b-dark.svg\"><img src=\"b-light.svg\" width=\"32\" height=\"32\" alt=\"B\"></picture>\n",
        "  <img src=\"hero.webp\" width=\"100%\" alt=\"Hero\">\n",
        "</p>\n",
    );
    assert_eq!(
        blocks(text, readme),
        json!([
            {"t": "p", "c": [{
                "t": "img",
                "src": "brand/lockup-black.svg",
                "alt": "Sikemux",
                "dark": "brand/lockup-white.svg",
                "width": 240,
            }]},
            {"t": "div", "align": "center", "c": [
                {"t": "p", "c": [
                    {"t": "img", "src": "a.svg", "alt": "A", "width": 32, "height": 32},
                    {"t": "img", "src": "b-light.svg", "alt": "B", "dark": "b-dark.svg", "width": 32, "height": 32},
                    {"t": "img", "src": "hero.webp", "alt": "Hero"},
                ]}
            ]},
        ])
    );
}

#[test]
fn typed_markup_is_never_read_as_an_address() {
    let typed = MarkdownOptions {
        html_as_text: true,
        ..CHAT
    };
    assert_eq!(
        blocks("<https://a.dev>", typed),
        json!([{"t": "p", "c": [{"t": "a", "href": "https://a.dev", "c": ["https://a.dev"]}]}])
    );
    assert_eq!(
        blocks("<a href=\"www.a.dev\">", typed),
        json!([{"t": "p", "c": ["<a href=\"www.a.dev\">"]}])
    );
}

#[test]
fn plain_commonmark_has_no_tables_strikes_or_bare_links() {
    let text = "| a |\n|---|\n\n~~x~~ https://a.dev";
    assert_eq!(
        blocks(text, MarkdownOptions::default()),
        json!([
            {"t": "p", "c": ["| a |\n|---|"]},
            {"t": "p", "c": ["~~x~~ https://a.dev"]},
        ])
    );
}

#[test]
fn inline_formatting_and_breaks() {
    assert_eq!(
        chat("*a* **b** ~~c~~ ~d~ `e`  \nf\ng\\\nh"),
        json!([{"t": "p", "c": [
            {"t": "em", "c": ["a"]}, " ",
            {"t": "strong", "c": ["b"]}, " ",
            {"t": "del", "c": ["c"]}, " ",
            {"t": "del", "c": ["d"]}, " ",
            {"t": "code", "v": "e"},
            {"t": "br"},
            "f\ng",
            {"t": "br"},
            "h",
        ]}])
    );
}

#[test]
fn footnotes_are_numbered_as_they_are_first_mentioned() {
    assert_eq!(
        chat("Backoff[^rfc] matters[^x].\n\n[^rfc]: See the RFC."),
        json!([
            {"t": "p", "c": ["Backoff", {"t": "fnref", "n": 1}, " matters[^x]."]},
            {"t": "fndef", "n": 1, "c": [{"t": "p", "c": ["See the RFC."]}]},
        ])
    );
}

#[test]
fn skip_returns_only_the_blocks_after_it() {
    let text = "# a\n\nb\n\n- c";
    assert_eq!(parse(text, CHAT, 2), parse(text, CHAT, 0)[2..].to_vec());
    assert!(parse(text, CHAT, 9).is_empty());
}

fn char_prefixes(text: &str) -> impl Iterator<Item = &str> {
    text.char_indices()
        .map(|(at, _)| &text[..at])
        .chain(std::iter::once(text))
}

/* A message arrives a few characters at a time and only its last two blocks
are read again: the line being written may yet join the block before it, as
a table row or a heading's underline does. Every block before those two
must already be final. */
#[test]
fn every_block_but_the_last_two_is_final_while_a_message_streams() {
    for sample in [
        include_str!("agent-reply.md"),
        include_str!("agent-review.md"),
    ] {
        let whole = parse(sample, CHAT, 0);
        for prefix in char_prefixes(sample) {
            let partial = parse(prefix, CHAT, 0);
            let settled = partial.len().saturating_sub(2);
            assert_eq!(partial[..settled], whole[..settled], "after {:?}", prefix);
        }
    }
}

#[test]
fn a_review_reads_like_github_shows_it() {
    let review = chat(include_str!("agent-review.md"));
    let kinds: Vec<&str> = review
        .as_array()
        .unwrap()
        .iter()
        .map(|block| block["t"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        ["h", "p", "ol", "hr", "p", "ul", "details", "p", "p", "ul"]
    );
    assert_eq!(review[2]["c"][2]["c"][1]["t"], "table");
    assert_eq!(review[6]["t"], "details");
    assert_eq!(
        review[6]["c"][0],
        json!({"t": "pre", "v": "ssh: connect to host dev port 22: Connection refused\nretrying in 500ms\n"})
    );
}

const ANSWER_MATH: MarkdownOptions = MarkdownOptions { math: true, ..CHAT };

fn answer(text: &str) -> Value {
    blocks(text, ANSWER_MATH)
}

#[test]
fn currency_amounts_and_inline_code_never_collide_with_inline_math() {
    let line1 = "Total including the one-time trial: **$440 in month 1** ($140/mo developer credits + $300 free trial on dev@example.com).";
    assert_eq!(
        answer(line1),
        json!([{"t": "p", "c": [
            "Total including the one-time trial: ",
            {"t": "strong", "c": ["$440 in month 1"]},
            " ($140/mo developer credits + $300 free trial on ",
            {"t": "a", "href": "mailto:dev@example.com", "c": ["dev@example.com"]},
            ").",
        ]}])
    );

    let line2 = "costs roughly **$2 to $6 total**, so `$140/mo` covers dozens of runs easily.";
    assert_eq!(
        answer(line2),
        json!([{"t": "p", "c": [
            "costs roughly ",
            {"t": "strong", "c": ["$2 to $6 total"]},
            ", so ",
            {"t": "code", "v": "$140/mo"},
            " covers dozens of runs easily.",
        ]}])
    );

    for plain in [
        "costs $2 to $6",
        "between $10 and $20.",
        "$100/mo and $300",
        "$100/mo vs $300",
        "costs $5 ($10 total)",
        "($5\u{2013}$10)",
        "5$, not 10$.",
        "US$100 and CA$200",
        "Set $PATH:$HOME",
        "rated $$ and $$$ on Yelp",
    ] {
        assert_eq!(
            answer(plain),
            json!([{"t": "p", "c": [plain]}]),
            "unexpected math parse in {plain:?}"
        );
    }

    assert_eq!(
        answer("costs **$2 to $6 total**"),
        json!([{"t": "p", "c": ["costs ", {"t": "strong", "c": ["$2 to $6 total"]}]}])
    );
    assert_eq!(
        answer("`$140/mo`"),
        json!([{"t": "p", "c": [{"t": "code", "v": "$140/mo"}]}])
    );
    assert_eq!(
        answer("It costs $100 and **$x$** is the answer ($y + 1$)."),
        json!([{"t": "p", "c": [
            "It costs $100 and ",
            {"t": "strong", "c": [{"t": "code", "v": "x", "math": true}]},
            " is the answer (",
            {"t": "code", "v": "y + 1", "math": true},
            ").",
        ]}])
    );
}

#[test]
fn real_inline_and_display_math_still_parse() {
    assert_eq!(
        answer("$x + y = z$, $E = mc^2$, $O(n \\log n)$, $2x + 1$, $\\alpha + \\beta$, $1 + 2 = 3$, and $n$th."),
        json!([{"t": "p", "c": [
            {"t": "code", "v": "x + y = z", "math": true}, ", ",
            {"t": "code", "v": "E = mc^2", "math": true}, ", ",
            {"t": "code", "v": "O(n \\log n)", "math": true}, ", ",
            {"t": "code", "v": "2x + 1", "math": true}, ", ",
            {"t": "code", "v": "\\alpha + \\beta", "math": true}, ", ",
            {"t": "code", "v": "1 + 2 = 3", "math": true}, ", and ",
            {"t": "code", "v": "n", "math": true}, "th.",
        ]}])
    );

    assert_eq!(
        answer("**$2x + 1$** and \\(a + b\\)"),
        json!([{"t": "p", "c": [
            {"t": "strong", "c": [{"t": "code", "v": "2x + 1", "math": true}]},
            " and ",
            {"t": "code", "v": "a + b", "math": true},
        ]}])
    );

    assert_eq!(
        answer("$$x^2$$"),
        json!([{"t": "p", "c": [{"t": "pre", "lang": "math", "v": "x^2\n"}]}])
    );
    assert_eq!(
        answer("$$\nE = mc^2\n$$"),
        json!([{"t": "p", "c": [{"t": "pre", "lang": "math", "v": "E = mc^2\n"}]}])
    );
    assert_eq!(
        answer("\\[E = mc^2\\]"),
        json!([{"t": "p", "c": [{"t": "pre", "lang": "math", "v": "E = mc^2\n"}]}])
    );
}

#[test]
fn dollars_inside_code_blocks_stay_unescaped_when_math_is_on() {
    let fenced = "```sh\necho $HOME $140\n```";
    assert_eq!(
        answer(fenced),
        json!([{"t": "pre", "lang": "sh", "v": "echo $HOME $140\n"}])
    );

    let indented = "Example:\n\n    echo $HOME $140\n";
    assert_eq!(
        answer(indented),
        json!([
            {"t": "p", "c": ["Example:"]},
            {"t": "pre", "v": "echo $HOME $140\n"},
        ])
    );
}

#[test]
fn currency_blocks_keep_exact_source_offsets_and_mentions() {
    let text = "Total: **$440 in month 1** ($140/mo + $300).\n\nSecond paragraph with `$140/mo` and $x^2$.";
    let (_, starts) = sikemux_markdown::parse_blocks(text, ANSWER_MATH);
    assert_eq!(starts, vec![0, text.find("Second").unwrap()]);

    let whole = parse(text, ANSWER_MATH, 0);
    for prefix in char_prefixes(text) {
        let partial = parse(prefix, ANSWER_MATH, 0);
        let settled = partial.len().saturating_sub(2);
        assert_eq!(partial[..settled], whole[..settled], "after {prefix:?}");
    }

    assert_eq!(
        sikemux_markdown::prefix_bare_names(
            "Total: **$440 from Nova** ($140/mo) and $Nova + 1$.",
            &["Nova"]
        ),
        Some("Total: **$440 from @Nova** ($140/mo) and $Nova + 1$.".to_owned())
    );
}

#[test]
fn empty_list_items_and_bare_markers_produce_no_empty_bullets() {
    for bare in [
        "-",
        "\n\n-",
        "-\n",
        "\n\n-\n",
        "- ",
        "* ",
        "+ ",
        "1. ",
        "- [ ] ",
        "- [x] ",
        "- \n  - ",
        "-\n\n-",
        "- \u{200b}",
    ] {
        assert_eq!(chat(bare), json!([]), "expected no blocks for {bare:?}");
    }

    assert_eq!(chat("---"), json!([{"t": "hr"}]));
    assert_eq!(
        chat("- first\n- \n- second"),
        json!([{"t": "ul", "c": [
            {"t": "li", "c": ["first"]},
            {"t": "li", "c": ["second"]},
        ]}])
    );

    let mut doc = sikemux_markdown::Doc::new(CHAT);
    doc.push("\n\n-\n");
    assert_eq!(doc.patch(), vec![]);

    let mut growing = sikemux_markdown::Doc::new(CHAT);
    growing.push("-");
    assert_eq!(growing.patch(), vec![]);
    growing.push(" one thing");
    assert_eq!(
        serde_json::to_value(growing.patch()).unwrap(),
        json!([{"p": [], "at": 0, "c": [{"t": "ul", "c": [{"t": "li", "c": ["one thing"]}]}]}])
    );
}

#[test]
fn continued_numbered_lists_after_section_labels_keep_their_start() {
    let text = concat!(
        "### Full Verified Engineering & Research Board (14 Plays)\n\n",
        "**A. Tier-1 Upstream Engine PRs (all verified 0 competing PRs today):**\n",
        "1. First play\n",
        "2. Second play\n",
        "3. Third play\n",
        "4. Fourth play\n",
        "5. Fifth play\n",
        "6. Sixth play\n",
        "7. Seventh play\n",
        "8. Eighth play\n\n",
        "**B. Original Systems Research + Upstream PR Combos (`@Nagisa` live-code smoking guns):**\n",
        "9. **`vLLM` 7-Bit BF16 GDN Recurrent State**\n",
        "10. **`Qwen4` Chaos Floor**\n",
        "11. **`Inkling-2-Mini` 3x Looped MoE**\n\n",
        "**C. Benchmark, Hardware & Ecosystem Plays:**\n",
        "12. **QuantCliff Session 2**\n",
    );

    let parsed = answer(text);
    let blocks = parsed.as_array().unwrap();
    assert_eq!(blocks.len(), 7);
    assert_eq!(blocks[0]["t"], "h");
    assert_eq!(blocks[1]["t"], "p");
    assert_eq!(blocks[2]["t"], "ol");
    assert_eq!(blocks[2].get("start"), None);
    assert_eq!(blocks[2]["c"].as_array().unwrap().len(), 8);
    assert_eq!(blocks[3]["t"], "p");
    assert_eq!(blocks[4]["t"], "ol");
    assert_eq!(blocks[4]["start"], 9);
    assert_eq!(blocks[4]["c"].as_array().unwrap().len(), 3);
    assert_eq!(blocks[5]["t"], "p");
    assert_eq!(blocks[6]["t"], "ol");
    assert_eq!(blocks[6]["start"], 12);
    assert_eq!(blocks[6]["c"].as_array().unwrap().len(), 1);

    let (_, starts) = sikemux_markdown::parse_blocks(text, ANSWER_MATH);
    assert_eq!(starts[4], text.find("9. ").unwrap());
    assert_eq!(starts[6], text.find("12. ").unwrap());

    let whole = parse(text, ANSWER_MATH, 0);
    for prefix in char_prefixes(text) {
        let partial = parse(prefix, ANSWER_MATH, 0);
        let settled = partial.len().saturating_sub(2);
        assert_eq!(partial[..settled], whole[..settled], "after {prefix:?}");
    }

    assert_eq!(
        chat("Section B\n9. first item\n   wrapped line\n10. second item"),
        json!([
            {"t": "p", "c": ["Section B"]},
            {"t": "ol", "start": 9, "c": [
                {"t": "li", "c": ["first item\nwrapped line"]},
                {"t": "li", "c": ["second item"]},
            ]},
        ])
    );

    assert_eq!(
        chat("**Phase B:**\n9) alpha\n10) beta"),
        json!([
            {"t": "p", "c": [{"t": "strong", "c": ["Phase B:"]}]},
            {"t": "ol", "start": 9, "c": [
                {"t": "li", "c": ["alpha"]},
                {"t": "li", "c": ["beta"]},
            ]},
        ])
    );

    assert_eq!(
        chat("> **B. Quoted:**\n> 9. alpha\n> 10. beta"),
        json!([
            {"t": "quote", "c": [
                {"t": "p", "c": [{"t": "strong", "c": ["B. Quoted:"]}]},
                {"t": "ol", "start": 9, "c": [
                    {"t": "li", "c": ["alpha"]},
                    {"t": "li", "c": ["beta"]},
                ]},
            ]}
        ])
    );
}

#[test]
fn wrapped_prose_years_and_code_blocks_are_not_split_into_lists() {
    assert_eq!(
        chat("We shipped in\n2026. Everything worked."),
        json!([{"t": "p", "c": ["We shipped in\n2026. Everything worked."]}])
    );

    assert_eq!(
        chat("Note:\n2026. Everything worked."),
        json!([{"t": "p", "c": ["Note:\n2026. Everything worked."]}])
    );

    assert_eq!(
        chat("```\nHeader:\n9. foo\n10. bar\n```"),
        json!([{"t": "pre", "v": "Header:\n9. foo\n10. bar\n"}])
    );

    assert_eq!(
        chat("Example:\n\n    Header:\n    9. foo\n    10. bar\n"),
        json!([
            {"t": "p", "c": ["Example:"]},
            {"t": "pre", "v": "Header:\n9. foo\n10. bar\n"},
        ])
    );

    assert_eq!(
        chat("Run `Header:\n9. foo\n10. bar`"),
        json!([{"t": "p", "c": ["Run ", {"t": "code", "v": "Header: 9. foo 10. bar"}]}])
    );
}
