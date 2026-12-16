use super::*;

const NOW: u64 = 1_800_000_000;

fn visit(store: &mut Store, url: &str, title: &str, times: u32) {
    for _ in 0..times {
        store.note(url, title, None, true, NOW);
    }
}

#[test]
fn finishes_a_typed_site_to_its_root() {
    let mut store = Store::default();
    visit(&mut store, "https://www.youtube.com/", "YouTube", 3);
    visit(
        &mut store,
        "https://www.youtube.com/watch?v=abc",
        "A video - YouTube",
        5,
    );

    let found = store.suggest("you", NOW);
    let completion = found.completion.unwrap();
    assert_eq!(completion.address, "youtube.com");
    assert_eq!(completion.url, "https://www.youtube.com/");
    assert_eq!(completion.title, "YouTube");
    assert_eq!(
        found
            .pages
            .iter()
            .map(|page| page.url.as_str())
            .collect::<Vec<_>>(),
        ["https://www.youtube.com/watch?v=abc"]
    );
    assert!(found.searches);
}

#[test]
fn keeps_www_when_it_was_typed() {
    let mut store = Store::default();
    visit(&mut store, "https://www.youtube.com/", "YouTube", 1);
    assert_eq!(
        store.suggest("www.yo", NOW).completion.unwrap().address,
        "www.youtube.com/"
    );
}

#[test]
fn follows_a_path_once_it_is_typed() {
    let mut store = Store::default();
    visit(
        &mut store,
        "https://github.com/nodelike?tab=repositories",
        "Your Repositories",
        2,
    );
    let completion = store.suggest("github.com/no", NOW).completion.unwrap();
    assert_eq!(completion.address, "github.com/nodelike?tab=repositories");
    assert_eq!(
        completion.url,
        "https://github.com/nodelike?tab=repositories"
    );
}

#[test]
fn matches_titles_and_ranks_by_use() {
    let mut store = Store::default();
    visit(
        &mut store,
        "https://studio.youtube.com/analytics",
        "Video analytics - YouTube Studio",
        1,
    );
    visit(
        &mut store,
        "https://www.youtube.com/watch?v=abc",
        "KREAM - YouTube",
        6,
    );
    let found = store.suggest("youtube", NOW);
    assert_eq!(
        found
            .pages
            .iter()
            .map(|page| page.title.as_str())
            .collect::<Vec<_>>(),
        ["KREAM - YouTube", "Video analytics - YouTube Studio"]
    );
    assert!(store
        .suggest("youtube kream", NOW)
        .pages
        .iter()
        .all(|page| page.title == "KREAM - YouTube"));
}

#[test]
fn typed_addresses_outrank_pages_passed_through() {
    let mut store = Store::default();
    visit(&mut store, "https://www.example.com/", "Example", 1);
    visit(&mut store, "https://example.org/", "Other", 3);
    store.note_typed("https://example.com/", NOW);
    assert_eq!(
        store.suggest("exa", NOW).completion.unwrap().url,
        "https://www.example.com/"
    );
}

#[test]
fn a_typed_address_never_opened_is_not_suggested() {
    let mut store = Store::default();
    store.note_typed("https://typo.example/", NOW);
    let found = store.suggest("typo", NOW);
    assert!(found.pages.is_empty());
    assert!(found.completion.is_none());
}

#[test]
fn only_web_pages_are_remembered_and_fragments_fold_together() {
    assert_eq!(remembered("about:blank"), None);
    assert_eq!(remembered("file:///tmp/a.html"), None);
    assert_eq!(
        remembered("https://a.dev/docs#intro").as_deref(),
        Some("https://a.dev/docs")
    );
}

#[test]
fn title_changes_do_not_count_as_visits() {
    let mut store = Store::default();
    assert!(!store.note("https://a.dev/", "A", None, false, NOW));
    visit(&mut store, "https://a.dev/", "", 1);
    assert!(store.note(
        "https://a.dev/",
        "A dev",
        Some("data:image/png;base64,x"),
        false,
        NOW
    ));
    assert_eq!(store.pages[0].visits, 1);
    assert_eq!(store.pages[0].title, "A dev");
    assert_eq!(
        store
            .suggest("a.d", NOW)
            .completion
            .unwrap()
            .icon
            .as_deref(),
        Some("data:image/png;base64,x")
    );
}

#[test]
fn offers_the_most_visited_sites_when_nothing_is_typed() {
    let mut store = Store::default();
    visit(&mut store, "https://www.youtube.com/", "YouTube", 1);
    visit(
        &mut store,
        "https://www.youtube.com/watch?v=a",
        "A - YouTube",
        3,
    );
    visit(
        &mut store,
        "https://www.youtube.com/watch?v=b",
        "B - YouTube",
        3,
    );
    visit(&mut store, "https://github.com/nodelike", "nodelike", 4);
    visit(&mut store, "http://localhost:3000/app", "Dev", 2);
    store.note_typed("https://never.example/", NOW);

    let found = store.suggest("  ", NOW);
    assert_eq!(found.completion, None);
    assert_eq!(
        found
            .pages
            .iter()
            .map(|page| (
                page.url.as_str(),
                page.title.as_str(),
                page.address.as_str()
            ))
            .collect::<Vec<_>>(),
        [
            ("https://www.youtube.com/", "YouTube", "youtube.com"),
            ("https://github.com/", "github.com", "github.com"),
            ("http://localhost:3000/", "localhost:3000", "localhost:3000"),
        ]
    );
}

#[test]
fn a_search_row_is_offered_for_the_typed_text() {
    let found = Store::default().suggest("rust lifetimes", NOW);
    assert!(found.searches);
    assert_eq!(
        found.search_url,
        "https://www.google.com/search?q=rust+lifetimes"
    );
    assert!(!Store::default().suggest("example.com", NOW).searches);
}

#[test]
fn forgets_the_oldest_pages_past_the_limit() {
    let mut store = Store::default();
    for index in 0..=MAX_PAGES {
        store.note(
            &format!("https://site{index}.dev/"),
            "",
            None,
            true,
            NOW + index as u64,
        );
    }
    assert_eq!(store.pages.len(), MAX_PAGES);
    assert!(store
        .pages
        .iter()
        .all(|page| page.url != "https://site0.dev/"));
}
