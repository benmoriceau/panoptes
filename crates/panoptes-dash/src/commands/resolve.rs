//! Resolves the session argument of `show` / `send` (full ID or unique prefix).

use panoptes_dash_protocol::SessionSnapshot;
use thiserror::Error;

/// Why a session argument did not designate exactly one session.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ResolveError {
    /// No session ID equals or starts with the query.
    #[error("no session found matching `{query}`")]
    NotFound {
        /// What the user typed.
        query: String,
    },
    /// The query is a prefix of several session IDs and equal to none.
    #[error("ambiguous session prefix `{query}` matches: {}", candidates.join(", "))]
    Ambiguous {
        /// What the user typed.
        query: String,
        /// Every matching session ID, in dashboard order.
        candidates: Vec<String>,
    },
}

/// Finds the session whose ID equals `query`, or else the only one whose ID starts with it.
///
/// An exact match wins even when `query` is also a prefix of other IDs.
///
/// # Errors
/// [`ResolveError::NotFound`] or [`ResolveError::Ambiguous`].
pub fn resolve_session<'a>(
    sessions: &'a [SessionSnapshot],
    query: &str,
) -> Result<&'a SessionSnapshot, ResolveError> {
    if let Some(exact) = sessions.iter().find(|s| s.session_id == query) {
        return Ok(exact);
    }
    let matches: Vec<&SessionSnapshot> = sessions
        .iter()
        .filter(|s| s.session_id.starts_with(query))
        .collect();
    match matches.as_slice() {
        [] => Err(ResolveError::NotFound {
            query: query.to_string(),
        }),
        [only] => Ok(only),
        _ => Err(ResolveError::Ambiguous {
            query: query.to_string(),
            candidates: matches.iter().map(|s| s.session_id.clone()).collect(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::session;
    use rstest::rstest;

    fn sessions() -> Vec<SessionSnapshot> {
        vec![
            session("abc").build(),
            session("abcdef").build(),
            session("xyz999").build(),
        ]
    }

    #[rstest]
    #[case::exact_id_that_is_also_a_prefix("abc", "abc")]
    #[case::exact_full_id("abcdef", "abcdef")]
    #[case::unique_prefix("xyz", "xyz999")]
    #[case::longer_unique_prefix("abcd", "abcdef")]
    fn resolves(#[case] query: &str, #[case] expected: &str) {
        let sessions = sessions();
        assert_eq!(
            resolve_session(&sessions, query).unwrap().session_id,
            expected
        );
    }

    #[test]
    fn unknown_id_is_not_found() {
        let err = resolve_session(&sessions(), "nope").unwrap_err();
        assert_eq!(
            err,
            ResolveError::NotFound {
                query: "nope".into()
            }
        );
        assert_eq!(err.to_string(), "no session found matching `nope`");
    }

    #[test]
    fn shared_prefix_is_ambiguous_and_lists_candidates() {
        let err = resolve_session(&sessions(), "ab").unwrap_err();
        assert_eq!(
            err,
            ResolveError::Ambiguous {
                query: "ab".into(),
                candidates: vec!["abc".into(), "abcdef".into()],
            }
        );
        assert_eq!(
            err.to_string(),
            "ambiguous session prefix `ab` matches: abc, abcdef"
        );
    }

    #[test]
    fn empty_session_list_is_not_found() {
        assert!(matches!(
            resolve_session(&[], "abc"),
            Err(ResolveError::NotFound { .. })
        ));
    }
}
