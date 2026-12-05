//! The admin area on the main host: sign-in, the signed-in home, the account page and
//! password reset (admin-auth; change admin-auth D3, D12).

pub mod account;
pub mod audit_log;
pub mod links;
pub mod login;
pub mod projects;
pub mod reports;
pub mod reset;
pub mod users;

use askama::Template;
use axum::Extension;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::auth::session::{LOGIN_PATH, SessionUser, expired_session_cookie, see_other};
use crate::auth::{AuthError, Role};
use crate::pages::{Chrome, html};
use crate::projects::Project;
use crate::routing::AppState;
use crate::screenshots::store as screenshots;

/// The part of the admin area a page belongs to: its top-bar link is marked current.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Dashboard,
    /// A project's reports and settings.
    Project,
    Projects,
    Users,
    Audit,
    Account,
}

/// A project in the top bar's switcher.
pub struct NavProject {
    pub slug: String,
    pub name: String,
    pub theme: crate::projects::Theme,
}

/// What `admin_base.html` shows of the signed-in account (web-ui: Page shell and
/// navigation).
pub struct Nav {
    pub email: String,
    pub csrf: String,
    /// Shows the project administration links.
    pub admin: bool,
    pub role: &'static str,
    pub section: Section,
    /// The projects the user may open, by slug.
    pub projects: Vec<NavProject>,
    /// The slug of the project the page belongs to.
    pub project: Option<String>,
}

impl Nav {
    /// The top bar of a page in `section`, reading the projects the user may open.
    pub async fn load(
        app: &AppState,
        user: &SessionUser,
        section: Section,
        project: Option<&str>,
    ) -> Result<Nav, Box<Response>> {
        let (id, role) = (user.user_id, user.role);
        let projects: Vec<Project> = app
            .db
            .read(move |conn| match role {
                Role::Admin => crate::projects::list(conn),
                Role::Maintainer => crate::projects::granted(conn, id),
            })
            .await
            .map_err(|error| Box::new(server_error(&error.into())))?;
        Ok(Nav::of(user, section, project, &projects))
    }

    /// The top bar from a list of the projects the user may open, already read.
    pub fn of(
        user: &SessionUser,
        section: Section,
        project: Option<&str>,
        projects: &[Project],
    ) -> Nav {
        Nav {
            email: user.email.clone(),
            csrf: user.csrf_field(),
            admin: user.role == Role::Admin,
            role: user.role.as_str(),
            section,
            projects: projects
                .iter()
                .map(|p| NavProject {
                    slug: p.slug.clone(),
                    name: p.settings.name.clone(),
                    theme: p.settings.theme,
                })
                .collect(),
            project: project.map(str::to_owned),
        }
    }

    /// The first letter of the address, for the account button.
    pub fn initial(&self) -> char {
        self.email
            .chars()
            .next()
            .unwrap_or('?')
            .to_ascii_uppercase()
    }

    fn current(&self) -> Option<&NavProject> {
        let slug = self.project.as_deref()?;
        self.projects.iter().find(|p| p.slug == slug)
    }

    /// The name of the page's project, for the switcher's button.
    pub fn project_name(&self) -> Option<&str> {
        self.current().map(|p| p.name.as_str())
    }

    /// The page's theme: its project's, else the default (web-ui: Project themes).
    pub fn theme(&self) -> &'static str {
        self.current()
            .map_or(crate::pages::DEFAULT_THEME, |p| p.theme.as_str())
    }
}

/// A failure of the server's own: logged without detail, answered 500.
pub fn server_error(error: &AuthError) -> Response {
    tracing::error!("admin request failed: {error}");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

#[derive(Template)]
#[template(path = "home.html")]
struct Home {
    chrome: Chrome,
    nav: Nav,
    role: &'static str,
    totp_enrolled: bool,
    /// The projects the user may work on (every project for the admin), each with its
    /// pending, open and in-progress counts.
    projects: Vec<(Project, (i64, i64, i64))>,
    /// For the admin: whether the instance's screenshot quota is full, and the projects
    /// taking screenshots whose own quota is (screenshots: Quotas).
    instance_quota_full: bool,
    projects_quota_full: Vec<String>,
}

/// `GET /admin`: the signed-in home, listing the projects the user may work on.
pub async fn home(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
) -> Response {
    let (id, role) = (user.user_id, user.role);
    let (project_mib, instance_mib) = app.screenshot_quota_mib;
    let listed = app
        .db
        .read(move |conn| {
            let projects = match role {
                Role::Admin => crate::projects::list(conn)?,
                Role::Maintainer => crate::projects::granted(conn, id)?,
            };
            let mut quotas = (false, Vec::new());
            if role == Role::Admin {
                quotas.0 = screenshots::instance_full(conn, instance_mib)?;
                for project in &projects {
                    if project.settings.screenshots_enabled
                        && screenshots::project_full(conn, project.id, project_mib)?
                    {
                        quotas.1.push(project.settings.name.clone());
                    }
                }
            }
            let projects = projects
                .into_iter()
                .map(|project| {
                    let counts = crate::reports::moderate::counts(conn, project.id)?;
                    Ok((project, counts))
                })
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok::<_, rusqlite::Error>((projects, quotas))
        })
        .await;
    let (projects, (instance_quota_full, projects_quota_full)) = match listed {
        Ok(listed) => listed,
        Err(error) => return server_error(&error.into()),
    };
    let listed: Vec<Project> = projects.iter().map(|(p, _)| p.clone()).collect();
    let nav = Nav::of(&user, Section::Dashboard, None, &listed);
    html(&Home {
        chrome: Chrome::themed(nav.theme()),
        nav,
        role: user.role.as_str(),
        totp_enrolled: user.totp_enrolled,
        projects,
        instance_quota_full,
        projects_quota_full,
    })
}

/// `POST /admin/logout`: deletes the session and expires its cookie.
pub async fn logout(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
) -> Response {
    let id = user.session_id;
    let deleted = app
        .db
        .write(move |tx| {
            tx.execute("DELETE FROM sessions WHERE id = ?1", [id])
                .map_err(AuthError::from)
        })
        .await;
    if let Err(error) = deleted {
        return server_error(&error);
    }
    let mut response = see_other(LOGIN_PATH);
    response
        .headers_mut()
        .insert(header::SET_COOKIE, expired_session_cookie());
    response
}

/// Every other `/admin` path, reached only with a session.
pub async fn not_found() -> StatusCode {
    StatusCode::NOT_FOUND
}
