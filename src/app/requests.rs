#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct SessionId(u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RequestId(u64);

#[derive(Debug)]
pub(crate) struct RequestTracker {
    session: SessionId,
    next_request: u64,
    latest_refresh: Option<RequestId>,
    reader: Option<RequestId>,
    active_mutations: Vec<RequestId>,
}

impl Default for RequestTracker {
    fn default() -> Self {
        Self {
            session: SessionId(0),
            next_request: 0,
            latest_refresh: None,
            reader: None,
            active_mutations: Vec::new(),
        }
    }
}

impl RequestTracker {
    pub(super) fn new_session(&mut self) -> SessionId {
        self.session = SessionId(self.session.0 + 1);
        self.latest_refresh = None;
        self.reader = None;
        self.active_mutations.clear();
        self.session
    }

    pub(super) fn is_current(&self, session: SessionId) -> bool {
        session == self.session
    }

    pub(super) fn next_request(&mut self) -> RequestId {
        self.next_request += 1;
        RequestId(self.next_request)
    }

    pub(super) fn start_refresh(&mut self) -> Option<RequestId> {
        if !self.active_mutations.is_empty() {
            return None;
        }
        let request = self.next_request();
        self.latest_refresh = Some(request);
        Some(request)
    }

    pub(super) fn complete_refresh(&mut self, session: SessionId, request: RequestId) -> bool {
        if session != self.session || self.latest_refresh != Some(request) {
            return false;
        }
        self.latest_refresh = None;
        true
    }

    pub(super) fn invalidate_refresh(&mut self) -> bool {
        self.latest_refresh.take().is_some()
    }

    pub(super) fn start_mutation(&mut self, session: SessionId) -> Option<RequestId> {
        if session != self.session {
            return None;
        }
        self.invalidate_refresh();
        let request = self.next_request();
        self.active_mutations.push(request);
        Some(request)
    }

    pub(super) fn finish_mutation(&mut self, session: SessionId, request: RequestId) -> bool {
        if session != self.session {
            return false;
        }
        let Some(position) = self.active_mutations.iter().position(|id| *id == request) else {
            return false;
        };
        self.active_mutations.remove(position);
        true
    }

    pub(super) fn start_reader(&mut self, session: SessionId) -> Option<RequestId> {
        if session != self.session {
            return None;
        }
        let request = self.next_request();
        self.reader = Some(request);
        Some(request)
    }

    pub(super) fn complete_reader(
        &mut self,
        session: SessionId,
        request: RequestId,
        item_id: &str,
        selected_item_id: Option<&str>,
    ) -> bool {
        if session != self.session
            || self.reader != Some(request)
            || selected_item_id != Some(item_id)
        {
            return false;
        }
        self.reader = None;
        true
    }

    pub(super) fn invalidate_reader(&mut self) {
        self.reader = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_refreshes_are_ignored_after_logout_and_new_session() {
        let mut tracker = RequestTracker::default();
        let first_session = tracker.new_session();
        let stale_request = tracker.start_refresh().unwrap();

        let second_session = tracker.new_session();
        assert_ne!(first_session, second_session);
        assert!(!tracker.complete_refresh(first_session, stale_request));
        assert!(tracker.is_current(second_session));

        let current_request = tracker.start_refresh().unwrap();
        assert!(tracker.complete_refresh(second_session, current_request));
        assert!(!tracker.complete_refresh(second_session, current_request));
    }

    #[test]
    fn newer_refresh_supersedes_older_one() {
        let mut tracker = RequestTracker::default();
        let session = tracker.new_session();
        let first = tracker.start_refresh().unwrap();
        let second = tracker.start_refresh().unwrap();

        assert!(!tracker.complete_refresh(session, first));
        assert!(tracker.complete_refresh(session, second));
    }

    #[test]
    fn mutations_invalidate_and_block_refreshes_until_finished() {
        let mut tracker = RequestTracker::default();
        let session = tracker.new_session();
        let refresh_before_archive = tracker.start_refresh().unwrap();
        let mutation = tracker.start_mutation(session).unwrap();

        assert!(!tracker.complete_refresh(session, refresh_before_archive));
        assert_eq!(tracker.start_refresh(), None);
        assert!(tracker.finish_mutation(session, mutation));

        let follow_up = tracker.start_refresh().unwrap();
        assert!(tracker.complete_refresh(session, follow_up));
    }

    #[test]
    fn overlapping_mutations_keep_refreshes_blocked_until_all_finish() {
        let mut tracker = RequestTracker::default();
        let session = tracker.new_session();
        let first = tracker.start_mutation(session).unwrap();
        let second = tracker.start_mutation(session).unwrap();

        assert!(tracker.finish_mutation(session, first));
        assert_eq!(tracker.start_refresh(), None);
        assert!(tracker.finish_mutation(session, second));
        assert!(!tracker.finish_mutation(session, second));
        assert!(tracker.start_refresh().is_some());
    }

    #[test]
    fn stale_mutation_from_previous_session_is_ignored() {
        let mut tracker = RequestTracker::default();
        let old_session = tracker.new_session();
        let mutation = tracker.start_mutation(old_session).unwrap();
        let new_session = tracker.new_session();

        assert!(!tracker.finish_mutation(old_session, mutation));
        assert!(tracker.is_current(new_session));
    }

    #[test]
    fn delayed_reader_result_must_match_session_request_and_bookmark() {
        let mut tracker = RequestTracker::default();
        let session = tracker.new_session();
        let first = tracker.start_reader(session).unwrap();
        let second = tracker.start_reader(session).unwrap();

        assert!(!tracker.complete_reader(session, first, "article-a", Some("article-a")));
        assert!(!tracker.complete_reader(session, second, "article-a", Some("article-b")));

        let matching = tracker.start_reader(session).unwrap();
        assert!(tracker.complete_reader(session, matching, "article-b", Some("article-b")));
        assert!(!tracker.complete_reader(session, matching, "article-b", Some("article-b")));

        let before_logout = tracker.start_reader(session).unwrap();
        let new_session = tracker.new_session();
        assert!(!tracker.complete_reader(
            new_session,
            before_logout,
            "article-b",
            Some("article-b")
        ));
    }
}
