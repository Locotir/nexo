//! Detached projects: mount, create, archive, delete.

use super::*;

/// Replace the session's mounted detached projects (`/project`).
pub(in crate::turn) async fn mount_projects(state: &Shared, slugs: Vec<String>) {
    let store = nexo_core::projects::ProjectStore::open_default();
    let mut valid = Vec::new();
    let mut missing = Vec::new();
    for raw in slugs {
        match nexo_core::projects::normalize_slug(&raw) {
            Ok(slug) => {
                if store.load(&slug).is_ok() {
                    if !valid.contains(&slug) {
                        valid.push(slug);
                    }
                } else {
                    missing.push(slug);
                }
            }
            Err(_) => missing.push(raw),
        }
    }
    let mut st = state.lock().await;
    if !missing.is_empty() {
        notice(&st.events, Level::Warn, format!("unknown project(s): {}", missing.join(", ")));
    }
    if valid.is_empty() || st.mounted_projects.iter().any(|slug| !valid.contains(slug)) {
        if let Err(e) = st.session.disable_auto_mount() {
            notice(&st.events, Level::Warn, format!("could not save project preference: {e}"));
        }
    }
    st.mounted_projects = valid.clone();
    *st.mounted_mirror.lock().unwrap_or_else(|e| e.into_inner()) = valid.clone();
    if let Err(e) = st.session.record_projects(valid.clone()) {
        notice(&st.events, Level::Warn, format!("could not save mounted projects to session: {e}"));
    }
    emit(&st.events, AgentEvent::ProjectsMounted { slugs: valid.clone() });
    let msg = if valid.is_empty() {
        "no projects mounted on this session".into()
    } else {
        format!("mounted projects: {}", valid.join(", "))
    };
    notice(&st.events, Level::Info, msg);
}

/// Create a detached project and mount it on this session.
pub(in crate::turn) async fn project_create(state: &Shared, slug: String, title: String, goal: String) {
    let store = nexo_core::projects::ProjectStore::open_default();
    let created = match store.create_project(&slug, &title, &goal) {
        Ok(p) => p,
        Err(e) => {
            let st = state.lock().await;
            notice(&st.events, Level::Error, e);
            return;
        }
    };
    let mut st = state.lock().await;
    if !st.mounted_projects.contains(&created.slug) {
        st.mounted_projects.push(created.slug.clone());
    }
    let mounted = st.mounted_projects.clone();
    *st.mounted_mirror.lock().unwrap_or_else(|e| e.into_inner()) = mounted.clone();
    let _ = st.session.record_projects(mounted.clone());
    emit(&st.events, AgentEvent::ProjectsMounted { slugs: mounted });
    notice(&st.events, Level::Info, format!("created and mounted project `{}` ({})", created.slug, created.title));
}

/// Archive or unarchive a detached project (unmounts if archived).
pub(in crate::turn) async fn project_archive(state: &Shared, slug: String, archived: bool) {
    let store = nexo_core::projects::ProjectStore::open_default();
    let updated = match store.set_archived(&slug, archived) {
        Ok(p) => p,
        Err(e) => {
            let st = state.lock().await;
            notice(&st.events, Level::Error, e);
            return;
        }
    };
    let mut st = state.lock().await;
    if archived {
        let _ = st.session.disable_auto_mount();
        st.mounted_projects.retain(|s| s != &updated.slug);
        let mounted = st.mounted_projects.clone();
        *st.mounted_mirror.lock().unwrap_or_else(|e| e.into_inner()) = mounted.clone();
        let _ = st.session.record_projects(mounted.clone());
        emit(&st.events, AgentEvent::ProjectsMounted { slugs: mounted });
    }
    let verb = if archived { "archived" } else { "restored" };
    notice(&st.events, Level::Info, format!("{verb} project `{}`", updated.slug));
}

/// Permanently delete a detached project and unmount it if mounted.
pub(in crate::turn) async fn project_delete(state: &Shared, slug: String) {
    let norm = match nexo_core::projects::normalize_slug(&slug) {
        Ok(s) => s,
        Err(e) => {
            let st = state.lock().await;
            notice(&st.events, Level::Error, e);
            return;
        }
    };
    let store = nexo_core::projects::ProjectStore::open_default();
    if let Err(e) = store.delete_project(&norm) {
        let st = state.lock().await;
        notice(&st.events, Level::Error, e);
        return;
    }
    let mut st = state.lock().await;
    let _ = st.session.disable_auto_mount();
    st.mounted_projects.retain(|s| s != &norm);
    let mounted = st.mounted_projects.clone();
    *st.mounted_mirror.lock().unwrap_or_else(|e| e.into_inner()) = mounted.clone();
    let _ = st.session.record_projects(mounted.clone());
    emit(&st.events, AgentEvent::ProjectsMounted { slugs: mounted });
    notice(&st.events, Level::Info, format!("deleted project `{norm}`"));
}
