mod apps;
mod ipc;

use std::{cell::RefCell, rc::Rc, time::Duration};

use rros_ipc::{Command, WindowState};
use slint::{ComponentHandle, Image, ModelRc, SharedString, Timer, TimerMode, VecModel};

slint::include_modules!();

/// Shell windows share this app ID; the compositor tells them apart by title.
pub const SHELL_APP_ID: &str = "org.rros.Shell";

fn clock_text() -> SharedString {
    chrono::Local::now()
        .format("%a %-d %b  %H:%M")
        .to_string()
        .into()
}

fn main() -> Result<(), slint::PlatformError> {
    let panel = Panel::new()?;
    slint::set_xdg_app_id(SHELL_APP_ID)?;
    let launcher = Launcher::new()?;

    panel.set_clock(clock_text());
    let clock_timer = Timer::default();
    let weak_panel = panel.as_weak();
    clock_timer.start(TimerMode::Repeated, Duration::from_secs(2), move || {
        if let Some(panel) = weak_panel.upgrade() {
            panel.set_clock(clock_text());
        }
    });

    let weak_panel = panel.as_weak();
    let compositor = ipc::Compositor::connect(move |windows| {
        let _ = weak_panel.upgrade_in_event_loop(move |panel| {
            let tasks: Vec<TaskItem> = windows
                .into_iter()
                .map(|w| TaskItem {
                    id: w.id as i32,
                    title: if w.title.is_empty() {
                        w.app_id
                    } else {
                        w.title
                    }
                    .into(),
                    focused: w.state == WindowState::Focused,
                    minimized: w.state == WindowState::Minimized,
                })
                .collect();
            panel.set_tasks(ModelRc::new(VecModel::from(tasks)));
        });
    });
    panel.on_task_clicked(move |id| compositor.send(Command::Toggle(id as u64)));

    // Apps are loaded when the launcher opens, so newly installed ones show up without a restart.
    let all_apps: Rc<RefCell<Vec<apps::App>>> = Rc::default();
    let shown: Rc<RefCell<Vec<usize>>> = Rc::default();

    let refresh = {
        let (all_apps, shown, weak) = (all_apps.clone(), shown.clone(), launcher.as_weak());
        move |query: &str| {
            let launcher = weak.unwrap();
            let query = query.to_lowercase();
            let all_apps = all_apps.borrow();
            let mut shown = shown.borrow_mut();
            *shown = (0..all_apps.len())
                .filter(|&i| all_apps[i].name.to_lowercase().contains(&query))
                .collect();
            let entries: Vec<AppEntry> = shown
                .iter()
                .map(|&i| {
                    let app = &all_apps[i];
                    let icon = app
                        .icon
                        .as_ref()
                        .and_then(|p| Image::load_from_path(p).ok());
                    AppEntry {
                        name: app.name.clone().into(),
                        has_icon: icon.is_some(),
                        letter: app
                            .name
                            .chars()
                            .next()
                            .unwrap_or('?')
                            .to_uppercase()
                            .to_string()
                            .into(),
                        icon: icon.unwrap_or_default(),
                    }
                })
                .collect();
            launcher.set_apps(ModelRc::new(VecModel::from(entries)));
        }
    };
    let refresh = Rc::new(refresh);

    let set_open = {
        let (weak_panel, weak_launcher, all_apps, refresh) = (
            panel.as_weak(),
            launcher.as_weak(),
            all_apps.clone(),
            refresh.clone(),
        );
        Rc::new(move |open: bool| {
            let (panel, launcher) = (weak_panel.unwrap(), weak_launcher.unwrap());
            panel.set_launcher_open(open);
            if open {
                *all_apps.borrow_mut() = apps::load_apps();
                launcher.set_query("".into());
                refresh("");
                let _ = launcher.show();
            } else {
                let _ = launcher.hide();
                launcher.set_apps(ModelRc::default());
            }
        })
    };

    let toggle = set_open.clone();
    let weak_panel = panel.as_weak();
    let click_toggle = toggle.clone();
    panel.on_launcher_clicked(move || click_toggle(!weak_panel.unwrap().get_launcher_open()));
    let close = set_open.clone();
    launcher.on_dismiss(move || close(false));
    launcher.on_query_edited(move |query| refresh(&query));
    launcher.on_launch(move |index| {
        let app = shown
            .borrow()
            .get(index as usize)
            .map(|&i| all_apps.borrow()[i].clone());
        if let Some(app) = app {
            apps::launch(&app);
        }
        set_open(false);
    });

    if std::env::args().any(|arg| arg == "--open-launcher") {
        let open = toggle.clone();
        Timer::single_shot(Duration::from_millis(500), move || open(true));
    }

    panel.run()
}
