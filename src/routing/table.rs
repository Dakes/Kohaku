//! Every route as data, with its security declarations (http-security: Per-route
//! security declarations; change foundation D12). `Route` has no `Default`, so a new
//! declaration fails to compile at every entry until each states it.

use axum::routing::{MethodRouter, any, get, post};

use super::AppState;
use crate::limits::rate::RateClass;

/// Which router serves a route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKind {
    /// Matched by exact path before host routing, for any `Host`.
    Internal,
    Main,
    Project,
    /// The main and every project router.
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoutePath {
    /// An axum path pattern such as `/static/{name}`.
    Pattern(&'static str),
    /// The router's fallback: every path no pattern matches.
    Fallback,
}

/// Who may use a route. Later changes add the project guards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Public,
    /// A signed-in account (admin-auth: Sessions): without a session GET and HEAD get
    /// `303` to the login page and other methods 403; with one, every state-changing
    /// request carries the session's CSRF token.
    Session,
    /// `Session`, then the admin only: any other account gets the 404 of a nonexistent
    /// path (change projects D2).
    Admin,
    /// `Session`, then the project of the path's `{slug}` bound together with the
    /// user's grant in one lookup: a missing project or grant gets the same 404
    /// (users-and-invites: Grants and project access; change users-and-invites D3).
    Project(Cap),
}

/// What a `Project` route does to its project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cap {
    /// Work on reports: every account granted the project, and the admin.
    Moderate,
    /// Project settings: the admin only.
    ProjectAdmin,
}

/// `Cache-Control` of every response (http-security: Cache-Control classes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheClass {
    NoStore,
    NoCache,
    /// `immutable` only on a 200 GET or HEAD serving a content-hashed asset, else
    /// `no-cache`.
    StaticAsset,
    /// `max-age=3600` on a 308 to a project's custom domain (projects: Canonical
    /// redirect to the custom domain), else `no-store`.
    CanonicalRedirect,
    /// A public page on the main host: `max-age=3600` on its 308 to the custom domain,
    /// else `no-cache` (moderation: Public pages and read API).
    PublicPage,
}

/// The route's Content-Security-Policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Csp {
    /// The release policy the header layer sets.
    Release,
    /// `default-src 'none'; frame-ancestors 'none'; sandbox`: served screenshots
    /// (screenshots: Serving screenshots).
    Screenshot,
}

/// Body cap and request deadline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyClass {
    /// 64 KiB, 15 s.
    Default,
    /// 25 MiB, 120 s: the report form with screenshots (http-security declared
    /// deviations; screenshots: Uploads).
    Upload,
}

impl BodyClass {
    pub fn cap(self) -> usize {
        match self {
            BodyClass::Default => 64 * 1024,
            BodyClass::Upload => 25 * 1024 * 1024,
        }
    }

    pub fn deadline(self) -> std::time::Duration {
        match self {
            BodyClass::Default => std::time::Duration::from_secs(15),
            BodyClass::Upload => std::time::Duration::from_secs(120),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Multipart {
    Rejected,
    /// Accepted and never parsed: one-click unsubscribe, whose senders post either
    /// encoding (reporter-verification: Unsubscribe).
    Ignored,
    /// Parsed by the handler: the report form with screenshots (screenshots: Uploads).
    Accepted,
}

/// Whether a request with neither `Origin` nor `Sec-Fetch-Site` may pass the origin
/// check (JSON API writes and one-click unsubscribe only, from later changes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Headerless {
    NotExempt,
    /// Passes rule 3 only: the JSON API writes, for native clients.
    Exempt,
}

/// Cross-origin reads (report-submission: Cross-origin API access): only public GET API
/// routes allow them, without credentials; no preflight ever gets CORS headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cors {
    None,
    /// `Access-Control-Allow-Origin: *` on GET and HEAD responses.
    PublicRead,
}

/// Body format of error responses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorFormat {
    Html,
    Json,
}

pub struct Route {
    pub host: HostKind,
    pub path: RoutePath,
    /// A concrete path the route matrix requests.
    pub example: String,
    pub methods: MethodRouter<AppState>,
    pub access: Access,
    pub cache: CacheClass,
    pub csp: Csp,
    pub body: BodyClass,
    pub multipart: Multipart,
    pub headerless: Headerless,
    pub cors: Cors,
    /// Rate classes drawn from, each only for the methods it covers.
    pub rate: &'static [RateClass],
    pub errors: ErrorFormat,
}

/// Every route Kohaku serves.
pub fn table() -> Vec<Route> {
    let mut routes = vec![
        Route {
            host: HostKind::Internal,
            path: RoutePath::Pattern("/healthz"),
            example: "/healthz".to_owned(),
            methods: get(super::internal::healthz),
            access: Access::Public,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Json,
        },
        Route {
            host: HostKind::Internal,
            path: RoutePath::Pattern(super::internal::TLS_ASK),
            example: "/.well-known/kohaku/tls-ask?domain=bugs.example.net".to_owned(),
            methods: get(super::internal::tls_ask),
            access: Access::Public,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Json,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/"),
            example: "/".to_owned(),
            methods: get(crate::pages::landing),
            access: Access::Public,
            cache: CacheClass::NoCache,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Read],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Both,
            path: RoutePath::Pattern("/static/{name}"),
            example: crate::assets::path("kohaku.css").to_owned(),
            methods: get(crate::assets::serve),
            access: Access::Public,
            cache: CacheClass::StaticAsset,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Fallback,
            example: "/does-not-exist".to_owned(),
            methods: get(crate::pages::not_found).fallback(crate::pages::not_found),
            access: Access::Public,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Read],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Project,
            path: RoutePath::Fallback,
            example: "/does-not-exist".to_owned(),
            methods: get(crate::pages::not_found).fallback(crate::pages::not_found),
            access: Access::Public,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Read],
            errors: ErrorFormat::Html,
        },
    ];
    routes.extend(admin_routes());
    routes.extend(submission_routes());
    routes.extend(project_routes());
    routes.extend(crate::dev::routes());
    routes
}

/// Token-shaped paths, for the route matrix.
const EXAMPLE_TOKEN: &str = "/admin/reset/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const EXAMPLE_SETUP: &str = "/admin/setup/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const EXAMPLE_INVITE: &str = "/admin/invite/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

/// The admin area (admin-auth; change admin-auth D3): main host only, `no-store`.
fn admin_routes() -> Vec<Route> {
    use crate::admin::{account, audit_log, links, login, projects, reports, reset, users};
    vec![
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin"),
            example: "/admin".to_owned(),
            methods: get(crate::admin::home),
            access: Access::Session,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Read],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/login"),
            example: "/admin/login".to_owned(),
            methods: get(login::form).post(login::submit),
            access: Access::Public,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Read, RateClass::Login],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/logout"),
            example: "/admin/logout".to_owned(),
            methods: post(crate::admin::logout),
            access: Access::Session,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/account"),
            example: "/admin/account".to_owned(),
            methods: get(account::show),
            access: Access::Session,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Read],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/account/password"),
            example: "/admin/account/password".to_owned(),
            methods: post(account::change_password),
            access: Access::Session,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Login],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/account/totp"),
            example: "/admin/account/totp".to_owned(),
            methods: post(account::start_totp),
            access: Access::Session,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Login],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/account/totp/confirm"),
            example: "/admin/account/totp/confirm".to_owned(),
            methods: post(account::confirm_totp),
            access: Access::Session,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Login],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/account/totp/disable"),
            example: "/admin/account/totp/disable".to_owned(),
            methods: post(account::disable_totp),
            access: Access::Session,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Login],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/account/recovery-codes"),
            example: "/admin/account/recovery-codes".to_owned(),
            methods: post(account::regenerate_codes),
            access: Access::Session,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Login],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/account/notifications"),
            example: "/admin/account/notifications".to_owned(),
            methods: post(account::set_notifications),
            access: Access::Session,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/account/sessions/end-others"),
            example: "/admin/account/sessions/end-others".to_owned(),
            methods: post(account::end_other_sessions),
            access: Access::Session,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/reset"),
            example: "/admin/reset".to_owned(),
            methods: get(reset::request_form).post(reset::request),
            access: Access::Public,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Read, RateClass::Reset],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/reset/{token}"),
            example: EXAMPLE_TOKEN.to_owned(),
            methods: get(reset::link_form).post(reset::link_submit),
            access: Access::Public,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Read, RateClass::Login],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/projects"),
            example: "/admin/projects".to_owned(),
            methods: get(projects::list).post(projects::create),
            access: Access::Admin,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Read],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/p/{slug}/settings"),
            example: "/admin/p/demo/settings".to_owned(),
            methods: get(projects::settings).post(projects::save),
            access: Access::Project(Cap::ProjectAdmin),
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Read],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/p/{slug}/delete"),
            example: "/admin/p/demo/delete".to_owned(),
            methods: post(projects::delete),
            access: Access::Project(Cap::ProjectAdmin),
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/setup/{token}"),
            example: EXAMPLE_SETUP.to_owned(),
            methods: get(links::setup_form).post(links::setup_submit),
            access: Access::Public,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Read, RateClass::Login],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/invite/{token}"),
            example: EXAMPLE_INVITE.to_owned(),
            methods: get(links::invite_form).post(links::invite_submit),
            access: Access::Public,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Read, RateClass::Login],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/audit"),
            example: "/admin/audit".to_owned(),
            methods: get(audit_log::list),
            access: Access::Admin,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Read],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/users"),
            example: "/admin/users".to_owned(),
            methods: get(users::list),
            access: Access::Admin,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Read],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/users/invite"),
            example: "/admin/users/invite".to_owned(),
            methods: post(users::invite),
            access: Access::Admin,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/users/invites/{id}/revoke"),
            example: "/admin/users/invites/1/revoke".to_owned(),
            methods: post(users::revoke),
            access: Access::Admin,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/users/require-2fa"),
            example: "/admin/users/require-2fa".to_owned(),
            methods: post(users::require_two_factor),
            access: Access::Admin,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/users/{id}"),
            example: "/admin/users/1".to_owned(),
            methods: get(users::show),
            access: Access::Admin,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Read],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/users/{id}/grants"),
            example: "/admin/users/1/grants".to_owned(),
            methods: post(users::set_grants),
            access: Access::Admin,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/users/{id}/disable"),
            example: "/admin/users/1/disable".to_owned(),
            methods: post(users::disable),
            access: Access::Admin,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/users/{id}/enable"),
            example: "/admin/users/1/enable".to_owned(),
            methods: post(users::enable),
            access: Access::Admin,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/users/{id}/reset-2fa"),
            example: "/admin/users/1/reset-2fa".to_owned(),
            methods: post(users::reset_two_factor),
            access: Access::Admin,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/p/{slug}"),
            example: "/admin/p/demo".to_owned(),
            methods: get(reports::list),
            access: Access::Project(Cap::Moderate),
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Read],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/p/{slug}/r/{number}"),
            example: "/admin/p/demo/r/1".to_owned(),
            methods: get(reports::show),
            access: Access::Project(Cap::Moderate),
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Read],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/p/{slug}/r/{number}/s/{id}"),
            example: "/admin/p/demo/r/1/s/AAAAAAAAAAAAAAAAAAAAAA".to_owned(),
            methods: get(reports::screenshot),
            access: Access::Project(Cap::Moderate),
            cache: CacheClass::NoStore,
            csp: Csp::Screenshot,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Read],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/p/{slug}/r/{number}/s/{id}/delete"),
            example: "/admin/p/demo/r/1/s/AAAAAAAAAAAAAAAAAAAAAA/delete".to_owned(),
            methods: post(reports::delete_screenshot),
            access: Access::Project(Cap::Moderate),
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/p/{slug}/r/{number}/approve"),
            example: "/admin/p/demo/r/1/approve".to_owned(),
            methods: post(reports::approve),
            access: Access::Project(Cap::Moderate),
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/p/{slug}/r/{number}/reject"),
            example: "/admin/p/demo/r/1/reject".to_owned(),
            methods: post(reports::reject),
            access: Access::Project(Cap::Moderate),
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/p/{slug}/r/{number}/status"),
            example: "/admin/p/demo/r/1/status".to_owned(),
            methods: post(reports::change_status),
            access: Access::Project(Cap::Moderate),
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/p/{slug}/r/{number}/priority"),
            example: "/admin/p/demo/r/1/priority".to_owned(),
            methods: post(reports::set_priority),
            access: Access::Project(Cap::Moderate),
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/p/{slug}/r/{number}/edit"),
            example: "/admin/p/demo/r/1/edit".to_owned(),
            methods: post(reports::edit),
            access: Access::Project(Cap::Moderate),
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/p/{slug}/r/{number}/kind"),
            example: "/admin/p/demo/r/1/kind".to_owned(),
            methods: post(reports::change_kind),
            access: Access::Project(Cap::Moderate),
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/p/{slug}/r/{number}/notes"),
            example: "/admin/p/demo/r/1/notes".to_owned(),
            methods: post(reports::add_note),
            access: Access::Project(Cap::Moderate),
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/p/{slug}/r/{number}/notes/{note}/edit"),
            example: "/admin/p/demo/r/1/notes/1/edit".to_owned(),
            methods: post(reports::edit_note),
            access: Access::Project(Cap::Moderate),
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/p/{slug}/r/{number}/notes/{note}/delete"),
            example: "/admin/p/demo/r/1/notes/1/delete".to_owned(),
            methods: post(reports::delete_note),
            access: Access::Project(Cap::Moderate),
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/p/{slug}/r/{number}/delete"),
            example: "/admin/p/demo/r/1/delete".to_owned(),
            methods: post(reports::delete),
            access: Access::Project(Cap::ProjectAdmin),
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/p/{slug}/bulk"),
            example: "/admin/p/demo/bulk?action=all".to_owned(),
            methods: get(reports::bulk_confirm).post(reports::bulk_reject),
            access: Access::Project(Cap::Moderate),
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Read],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/p/{slug}/r/{number}/erase-contact"),
            example: "/admin/p/demo/r/1/erase-contact".to_owned(),
            methods: post(reports::erase_contact),
            access: Access::Project(Cap::ProjectAdmin),
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[],
            errors: ErrorFormat::Html,
        },
        // RFC 8058 senders post with neither Origin nor Sec-Fetch-Site, either encoding;
        // the path's token is the whole request. The POST takes its own `read` token.
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/unsubscribe/{token}"),
            example: "/unsubscribe/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_owned(),
            methods: get(crate::reports::verification::unsubscribe_form)
                .post(crate::reports::verification::unsubscribe),
            access: Access::Public,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Ignored,
            headerless: Headerless::Exempt,
            cors: Cors::None,
            rate: &[RateClass::Read],
            errors: ErrorFormat::Html,
        },
        // Unknown admin paths answer like known ones until signed in, then 404. A
        // catch-all never matches an empty rest, so `/admin/` has its own entry.
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/"),
            example: "/admin/".to_owned(),
            methods: any(crate::admin::not_found),
            access: Access::Session,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Read],
            errors: ErrorFormat::Html,
        },
        Route {
            host: HostKind::Main,
            path: RoutePath::Pattern("/admin/{*rest}"),
            example: "/admin/does-not-exist".to_owned(),
            methods: any(crate::admin::not_found),
            access: Access::Session,
            cache: CacheClass::NoStore,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Read],
            errors: ErrorFormat::Html,
        },
    ]
}

/// `/p/{slug}/…` on the main host: the canonical redirect (projects; change projects
/// D5). An empty rest does not match a catch-all, so `/p/{slug}/` has its own entry.
fn project_routes() -> Vec<Route> {
    ["/p/{slug}/{*rest}"]
        .into_iter()
        .zip(["/p/demo/nothing/here"])
        .map(|(pattern, example)| Route {
            host: HostKind::Main,
            path: RoutePath::Pattern(pattern),
            example: example.to_owned(),
            methods: get(crate::projects::redirect::canonical).fallback(crate::pages::not_found),
            access: Access::Public,
            cache: CacheClass::CanonicalRedirect,
            csp: Csp::Release,
            body: BodyClass::Default,
            multipart: Multipart::Rejected,
            headerless: Headerless::NotExempt,
            cors: Cors::None,
            rate: &[RateClass::Read],
            errors: ErrorFormat::Html,
        })
        .collect()
}

/// One public project route on both hosts: at `/p/{slug}{path}` on the main host and at
/// `{path}` on a project host.
struct Public {
    path: &'static str,
    main: &'static str,
    example: &'static str,
    methods: fn() -> MethodRouter<AppState>,
    /// An HTML page, which the main host redirects to a custom domain.
    page: bool,
    cache: CacheClass,
    cors: Cors,
    headerless: Headerless,
    rate: &'static [RateClass],
    /// `Upload` only for the report form, the one route taking screenshots.
    body: BodyClass,
    csp: Csp,
}

/// The public project routes: lists and report pages, the report form, and the JSON
/// API (report-submission; moderation; change report-submission D6, moderation D6).
fn submission_routes() -> Vec<Route> {
    use crate::reports::{pages, plus_one, submit, verification};
    let routes = [
        Public {
            path: "/",
            main: "/p/{slug}/",
            example: "/",
            methods: || get(pages::list_page),
            page: true,
            cache: CacheClass::NoCache,
            cors: Cors::None,
            headerless: Headerless::NotExempt,
            rate: &[RateClass::Read],
            body: BodyClass::Default,
            csp: Csp::Release,
        },
        Public {
            path: "/r/{number}",
            main: "/p/{slug}/r/{number}",
            example: "/r/1",
            methods: || get(pages::report_page),
            page: true,
            cache: CacheClass::NoCache,
            cors: Cors::None,
            headerless: Headerless::NotExempt,
            rate: &[RateClass::Read],
            body: BodyClass::Default,
            csp: Csp::Release,
        },
        Public {
            path: "/new",
            main: "/p/{slug}/new",
            example: "/new",
            methods: || get(submit::form).post(submit::submit_form),
            page: true,
            cache: CacheClass::NoStore,
            cors: Cors::None,
            headerless: Headerless::NotExempt,
            rate: &[RateClass::Read, RateClass::Submit],
            body: BodyClass::Upload,
            csp: Csp::Release,
        },
        Public {
            path: "/r/{number}/s/{id}",
            main: "/p/{slug}/r/{number}/s/{id}",
            example: "/r/1/s/AAAAAAAAAAAAAAAAAAAAAA",
            methods: || get(pages::screenshot),
            // Served on both hosts: an image is not a page to move to a custom domain.
            page: false,
            cache: CacheClass::NoCache,
            cors: Cors::None,
            headerless: Headerless::NotExempt,
            rate: &[RateClass::Read],
            body: BodyClass::Default,
            csp: Csp::Screenshot,
        },
        Public {
            path: "/r/{number}/plus-one",
            main: "/p/{slug}/r/{number}/plus-one",
            example: "/r/1/plus-one",
            methods: || post(plus_one::vote_form),
            page: true,
            cache: CacheClass::NoStore,
            cors: Cors::None,
            headerless: Headerless::NotExempt,
            rate: &[RateClass::PlusOne],
            body: BodyClass::Default,
            csp: Csp::Release,
        },
        Public {
            path: "/received",
            main: "/p/{slug}/received",
            example: "/received",
            methods: || get(submit::received),
            page: true,
            cache: CacheClass::NoStore,
            cors: Cors::None,
            headerless: Headerless::NotExempt,
            rate: &[RateClass::Read],
            body: BodyClass::Default,
            csp: Csp::Release,
        },
        Public {
            path: "/api/v1/challenge",
            main: "/p/{slug}/api/v1/challenge",
            example: "/api/v1/challenge?purpose=submit",
            methods: || get(submit::challenge_json),
            page: false,
            cache: CacheClass::NoStore,
            cors: Cors::PublicRead,
            headerless: Headerless::NotExempt,
            rate: &[RateClass::Read],
            body: BodyClass::Default,
            csp: Csp::Release,
        },
        Public {
            path: "/api/v1/reports",
            main: "/p/{slug}/api/v1/reports",
            example: "/api/v1/reports",
            methods: || get(pages::list_json).post(submit::submit_json),
            page: false,
            cache: CacheClass::NoCache,
            cors: Cors::PublicRead,
            headerless: Headerless::Exempt,
            rate: &[RateClass::Read, RateClass::Submit],
            body: BodyClass::Default,
            csp: Csp::Release,
        },
        Public {
            path: "/api/v1/reports/{number}/plus-one",
            main: "/p/{slug}/api/v1/reports/{number}/plus-one",
            example: "/api/v1/reports/1/plus-one",
            methods: || post(plus_one::vote_json),
            page: false,
            cache: CacheClass::NoStore,
            cors: Cors::None,
            headerless: Headerless::Exempt,
            rate: &[RateClass::PlusOne],
            body: BodyClass::Default,
            csp: Csp::Release,
        },
        Public {
            path: "/api/v1/reports/{number}",
            main: "/p/{slug}/api/v1/reports/{number}",
            example: "/api/v1/reports/1",
            methods: || get(pages::report_json_route),
            page: false,
            cache: CacheClass::NoCache,
            cors: Cors::PublicRead,
            headerless: Headerless::NotExempt,
            rate: &[RateClass::Read],
            body: BodyClass::Default,
            csp: Csp::Release,
        },
    ];
    let verification_routes = [
        Public {
            path: "/verify/send",
            main: "/p/{slug}/verify/send",
            example: "/verify/send",
            methods: || post(verification::send_form),
            page: true,
            cache: CacheClass::NoStore,
            cors: Cors::None,
            headerless: Headerless::NotExempt,
            rate: &[RateClass::Otp],
            body: BodyClass::Default,
            csp: Csp::Release,
        },
        Public {
            path: "/verify/check",
            main: "/p/{slug}/verify/check",
            example: "/verify/check",
            methods: || post(verification::check_form),
            page: true,
            cache: CacheClass::NoStore,
            cors: Cors::None,
            headerless: Headerless::NotExempt,
            rate: &[RateClass::Otp],
            body: BodyClass::Default,
            csp: Csp::Release,
        },
        Public {
            path: "/api/v1/otp/send",
            main: "/p/{slug}/api/v1/otp/send",
            example: "/api/v1/otp/send",
            methods: || post(verification::send_json),
            page: false,
            cache: CacheClass::NoStore,
            cors: Cors::None,
            headerless: Headerless::Exempt,
            rate: &[RateClass::Otp],
            body: BodyClass::Default,
            csp: Csp::Release,
        },
        Public {
            path: "/api/v1/otp/verify",
            main: "/p/{slug}/api/v1/otp/verify",
            example: "/api/v1/otp/verify",
            methods: || post(verification::verify_json),
            page: false,
            cache: CacheClass::NoStore,
            cors: Cors::None,
            headerless: Headerless::Exempt,
            rate: &[RateClass::Otp],
            body: BodyClass::Default,
            csp: Csp::Release,
        },
    ];
    let mut table = Vec::new();
    for route in routes.into_iter().chain(verification_routes) {
        let main_example = format!("/p/demo{}", route.example);
        for (host, pattern, example) in [
            (HostKind::Main, route.main, main_example),
            (HostKind::Project, route.path, route.example.to_owned()),
        ] {
            // Main-host pages of a project with a custom domain redirect there (D5).
            let cache = match (route.page, host, route.cache) {
                (true, HostKind::Main, CacheClass::NoCache) => CacheClass::PublicPage,
                (true, HostKind::Main, _) => CacheClass::CanonicalRedirect,
                (_, _, cache) => cache,
            };
            table.push(Route {
                host,
                path: RoutePath::Pattern(pattern),
                example,
                methods: (route.methods)(),
                access: Access::Public,
                cache,
                csp: route.csp,
                body: route.body,
                multipart: match route.body {
                    BodyClass::Upload => Multipart::Accepted,
                    BodyClass::Default => Multipart::Rejected,
                },
                headerless: route.headerless,
                cors: route.cors,
                rate: route.rate,
                errors: if route.page || route.csp == Csp::Screenshot {
                    ErrorFormat::Html
                } else {
                    ErrorFormat::Json
                },
            });
        }
    }
    // `/p/{slug}` without the slash: the same list (a catch-all never matches it).
    table.push(Route {
        host: HostKind::Main,
        path: RoutePath::Pattern("/p/{slug}"),
        example: "/p/demo".to_owned(),
        methods: get(pages::list_page),
        access: Access::Public,
        cache: CacheClass::PublicPage,
        csp: Csp::Release,
        body: BodyClass::Default,
        multipart: Multipart::Rejected,
        headerless: Headerless::NotExempt,
        cors: Cors::None,
        rate: &[RateClass::Read],
        errors: ErrorFormat::Html,
    });
    table
}
