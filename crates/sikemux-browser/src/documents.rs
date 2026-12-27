//! The pages a tab has loaded as whole documents, with the answer each got.
//! A page's own recorder only sees the calls its scripts make, and a load that
//! fails never gets a page to record anything in.

use std::collections::VecDeque;
use std::time::Instant;

use serde::Serialize;

const MAX_DOCUMENTS: usize = 20;

/// What WebKit reports as a tab's top-level load moves along. `navigation`
/// tells loads apart, since a load that was cut short by the next one can
/// report its end after the next one started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocumentEvent {
    Started {
        navigation: usize,
        url: String,
    },
    Responded {
        url: String,
        status: Option<u16>,
        mime_type: String,
    },
    /// The top-level document finished parsing (DOMContentLoaded), even if subresources remain.
    Ready,
    Finished {
        navigation: usize,
    },
    Failed {
        navigation: usize,
        url: Option<String>,
        error: String,
        provisional: bool,
    },
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DocumentLoad {
    pub url: String,
    pub status: Option<u16>,
    pub mime_type: Option<String>,
    pub error: Option<String>,
    pub duration_ms: Option<u64>,
    #[serde(skip)]
    navigation: Option<usize>,
    #[serde(skip)]
    started: Option<Instant>,
    #[serde(skip)]
    open: bool,
    #[serde(skip)]
    provisional_failure: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DocumentLog {
    loads: VecDeque<DocumentLoad>,
    latest_ready: bool,
}

impl DocumentLog {
    /// Returns true when the event failed the tab's latest load, which leaves
    /// the tab with nothing more coming.
    pub fn note(&mut self, event: DocumentEvent) -> bool {
        match event {
            DocumentEvent::Started { navigation, url } => {
                self.begin(url, Some(navigation), Some(Instant::now()));
                false
            }
            DocumentEvent::Responded {
                url,
                status,
                mime_type,
            } => {
                if !self.loads.back().is_some_and(|load| load.open) {
                    self.begin(url.clone(), None, None);
                }
                if let Some(latest) = self.loads.back_mut() {
                    latest.url = url;
                    latest.status = status;
                    latest.mime_type = Some(mime_type).filter(|mime| !mime.is_empty());
                }
                false
            }
            DocumentEvent::Ready => {
                self.latest_ready = true;
                false
            }
            DocumentEvent::Finished { navigation } => {
                if let Some(load) = self.open_load(navigation) {
                    load.close(None);
                }
                false
            }
            DocumentEvent::Failed {
                navigation,
                url,
                error,
                provisional,
            } => {
                let latest = self.loads.len().checked_sub(1);
                if let Some(index) = self.open_index(navigation) {
                    if let Some(load) = self.loads.get_mut(index) {
                        if let Some(failed_url) =
                            url.filter(|u| !u.is_empty() && u != crate::BLANK_URL)
                        {
                            if load.url.is_empty() || load.url == crate::BLANK_URL {
                                load.url = failed_url;
                            }
                        }
                        load.provisional_failure = provisional;
                        load.close(Some(error));
                    }
                    return Some(index) == latest;
                }
                let already_seen = navigation != 0
                    && self
                        .loads
                        .iter()
                        .any(|load| load.navigation == Some(navigation));
                let newer_open = self.loads.back().is_some_and(|load| load.open);
                if already_seen || newer_open {
                    return false;
                }
                self.begin(url.unwrap_or_default(), Some(navigation), None);
                if let Some(load) = self.loads.back_mut() {
                    load.provisional_failure = provisional;
                    load.close(Some(error));
                }
                true
            }
        }
    }

    pub fn latest_is_closed(&self) -> bool {
        self.loads.back().is_some_and(|load| !load.open)
    }

    pub fn latest_is_ready(&self) -> bool {
        self.latest_ready || self.latest_is_closed()
    }

    /// Oldest first. `since_current` keeps only the load that produced the
    /// page on screen and any tried after it.
    pub fn loads(&self, since_current: bool) -> Vec<DocumentLoad> {
        let from = if since_current {
            self.loads
                .iter()
                .rposition(|load| load.status.is_some() && load.error.is_none())
                .unwrap_or(0)
        } else {
            0
        };
        self.loads.iter().skip(from).cloned().collect()
    }

    fn begin(&mut self, url: String, navigation: Option<usize>, started: Option<Instant>) {
        self.latest_ready = false;
        self.loads.push_back(DocumentLoad {
            url,
            status: None,
            mime_type: None,
            error: None,
            duration_ms: None,
            navigation,
            started,
            open: true,
            provisional_failure: false,
        });
        if self.loads.len() > MAX_DOCUMENTS {
            self.loads.pop_front();
        }
    }

    /// A tab's first load starts before anyone is listening, so it is first
    /// heard of by its answer and carries no navigation to match on.
    fn open_index(&self, navigation: usize) -> Option<usize> {
        self.loads
            .iter()
            .rposition(|load| load.open && load.navigation == Some(navigation))
            .or_else(|| {
                self.loads
                    .iter()
                    .rposition(|load| load.open && load.navigation.is_none())
            })
    }

    fn open_load(&mut self, navigation: usize) -> Option<&mut DocumentLoad> {
        let index = self.open_index(navigation)?;
        self.loads.get_mut(index)
    }
}

impl DocumentLoad {
    pub fn is_navigation_failure(&self) -> bool {
        let Some(error) = self.error.as_deref() else {
            return false;
        };
        if error == "cancelled" {
            return false;
        }
        if self.status.is_some() && error.contains("WebKitErrorDomain 102") {
            return false;
        }
        self.provisional_failure || self.status.is_none()
    }

    fn close(&mut self, error: Option<String>) {
        self.error = error;
        self.duration_ms = self
            .started
            .map(|started| started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64);
        self.open = false;
    }
}

#[cfg(test)]
#[path = "documents_tests.rs"]
mod tests;
