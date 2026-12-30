//! JSON-RPC 2.0 method names.
//!
//! The first group are requests the dashboard core sends to a plugin; the second group are
//! notifications a plugin sends to the core on its own.

/// Core → plugin: returns the plugin's [`ProviderManifest`](crate::ProviderManifest).
pub const HANDSHAKE: &str = "agent.handshake";
/// Core → plugin: returns a [`ListSessionsResult`](crate::ListSessionsResult).
pub const LIST_SESSIONS: &str = "agent.list_sessions";
/// Core → plugin: returns a [`ListLinksResult`](crate::ListLinksResult).
pub const LIST_LINKS: &str = "agent.list_links";
/// Core → plugin: returns a [`GetConversationResult`](crate::GetConversationResult).
pub const GET_CONVERSATION: &str = "agent.get_conversation";
/// Core → plugin: returns a [`SendMessageResult`](crate::SendMessageResult).
pub const SEND_MESSAGE: &str = "agent.send_message";
/// Core → plugin: returns a [`StartSessionResult`](crate::StartSessionResult).
pub const START_SESSION: &str = "agent.start_session";
/// Core → plugin: returns a [`ResumeSessionResult`](crate::ResumeSessionResult).
pub const RESUME_SESSION: &str = "agent.resume_session";
/// Core → plugin: returns a [`RestartSessionResult`](crate::RestartSessionResult).
pub const RESTART_SESSION: &str = "agent.restart_session";
/// Core → plugin: returns a [`ListModelsResult`](crate::ListModelsResult).
pub const LIST_MODELS: &str = "agent.list_models";
/// Core → plugin: returns a [`SetModelResult`](crate::SetModelResult).
pub const SET_MODEL: &str = "agent.set_model";
/// Core → plugin: returns a [`SetTitleResult`](crate::SetTitleResult).
pub const SET_TITLE: &str = "agent.set_title";
/// Core → plugin: returns a [`ShutdownResult`](crate::ShutdownResult); the plugin then exits.
pub const SHUTDOWN: &str = "agent.shutdown";

/// Plugin → core: [`PluginNotification::SessionUpsert`](crate::PluginNotification).
pub const SESSION_UPSERT: &str = "agent.session_upsert";
/// Plugin → core: [`PluginNotification::SessionRemove`](crate::PluginNotification).
pub const SESSION_REMOVE: &str = "agent.session_remove";
/// Plugin → core: [`PluginNotification::SessionsSnapshot`](crate::PluginNotification).
pub const SESSIONS_SNAPSHOT: &str = "agent.sessions_snapshot";
/// Plugin → core: [`PluginNotification::LinksSnapshot`](crate::PluginNotification).
pub const LINKS_SNAPSHOT: &str = "agent.links_snapshot";
/// Plugin → core: [`PluginNotification::ConversationSnapshot`](crate::PluginNotification).
pub const CONVERSATION_SNAPSHOT: &str = "agent.conversation_snapshot";

#[cfg(test)]
mod tests {
    use crate::methods;
    use rstest::rstest;

    #[rstest]
    #[case(methods::HANDSHAKE, "agent.handshake")]
    #[case(methods::LIST_SESSIONS, "agent.list_sessions")]
    #[case(methods::LIST_LINKS, "agent.list_links")]
    #[case(methods::GET_CONVERSATION, "agent.get_conversation")]
    #[case(methods::SEND_MESSAGE, "agent.send_message")]
    #[case(methods::START_SESSION, "agent.start_session")]
    #[case(methods::RESUME_SESSION, "agent.resume_session")]
    #[case(methods::SHUTDOWN, "agent.shutdown")]
    #[case(methods::SESSION_UPSERT, "agent.session_upsert")]
    #[case(methods::SESSION_REMOVE, "agent.session_remove")]
    #[case(methods::SESSIONS_SNAPSHOT, "agent.sessions_snapshot")]
    #[case(methods::LINKS_SNAPSHOT, "agent.links_snapshot")]
    #[case(methods::CONVERSATION_SNAPSHOT, "agent.conversation_snapshot")]
    fn method_constants_match_the_documented_wire_names(
        #[case] constant: &str,
        #[case] wire: &str,
    ) {
        assert_eq!(constant, wire);
    }
}
