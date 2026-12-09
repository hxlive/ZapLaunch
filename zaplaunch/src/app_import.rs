use super::*;
use slint::winit_030::{winit::platform::windows::WindowExtWindows, WinitWindowAccessor};
use std::collections::{HashMap, HashSet};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use zaplaunch_core::GroupConfig;
use zaplaunch_ui::{ImportRow, ImportWindow};

struct Entry { button: ButtonConfig, store: bool, selected: bool }

fn shortcuts(dir: PathBuf, paths: &mut Vec<PathBuf>) {
    let Ok(files) = dir.read_dir() else { return };
    for file in files.flatten() {
        let Ok(kind) = file.file_type() else { continue };
        let path = file.path();
        use std::os::windows::fs::MetadataExt;
        if file.metadata().map_or(true, |m| m.file_attributes() & 0x400 != 0) { continue; }
        if kind.is_dir() { shortcuts(path, paths); }
        else if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("lnk")) { paths.push(path); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn button(target: &str, params: &str) -> ButtonConfig {
        ButtonConfig { target: target.into(), params: params.into(), ..empty_button() }
    }

    fn group(name: &str, buttons: Vec<ButtonConfig>) -> GroupConfig {
        GroupConfig { name: name.into(), buttons }
    }

    #[test]
    fn selection_partitions_by_launch_identity_in_target_group() {
        let candidates = [button(r"C:\ÄPP.exe", ""), button(r"C:\ÄPP.exe", "-safe"), button("other.exe", "")];
        for existing in 0..8 {
            let original = vec![
                group("A", candidates.iter().enumerate().filter(|(i, _)| existing & (1 << i) != 0)
                    .map(|(_, b)| ButtonConfig { target: b.target.to_lowercase(), ..b.clone() }).collect()),
                group("B", candidates.to_vec()),
            ];
            let mut draft = Draft::new(original.clone());
            for chosen in 0..8 {
                draft.entries = candidates.iter().enumerate().map(|(i, button)| Entry {
                    button: button.clone(), store: false, selected: chosen & (1 << i) != 0,
                }).collect();
                for (target, mask) in [(0, existing), (1, 7), (2, 0)] {
                    let actual: Vec<_> = draft.selected(target).collect();
                    let expected: Vec<_> = candidates.iter().enumerate()
                        .filter(|(i, _)| chosen & (1 << i) != 0)
                        .map(|(i, b)| (b, mask & (1 << i) != 0)).collect();
                    assert_eq!(actual, expected);
                    assert_eq!(draft.groups, original, "preview must not mutate groups");
                }
            }
        }
    }

    #[test]
    fn undo_requires_unmodified_target_and_preserves_new_group_indices() {
        let saved = group("Imported", vec![button("app.exe", "")]);
        for created in [false, true] {
            for edited in [false, true] {
                for added_later in [false, true] {
                    let mut groups = vec![group("Other", vec![]), saved.clone()];
                    if edited {
                        groups[1].buttons.push(button("later.exe", ""));
                    }
                    if added_later {
                        groups.push(group("Later", vec![]));
                    }
                    assert_eq!(undo_allowed(&groups, 1, &saved, created), !edited && (!created || !added_later));
                    groups.swap(0, 1);
                    assert!(!undo_allowed(&groups, 1, &saved, created));
                }
            }
        }
    }
}
#[derive(Clone, PartialEq, Eq, Hash)]
struct LaunchKey {
    target: String,
    params: String,
    work_dir: String,
    window_state: String,
}

impl From<&ButtonConfig> for LaunchKey {
    fn from(button: &ButtonConfig) -> Self {
        Self {
            target: button.target.to_lowercase(),
            params: button.params.clone(),
            work_dir: button.work_dir.to_lowercase(),
            window_state: button.window_state.clone(),
        }
    }
}
fn discover() -> (Vec<Entry>, String) {
    let mut entries = Vec::new();
    let mut paths = Vec::new();
    for var in ["APPDATA","ProgramData"] {
        if let Some(root) = std::env::var_os(var) { shortcuts(PathBuf::from(root).join(r"Microsoft\Windows\Start Menu\Programs"), &mut paths); }
    }
    paths.sort();
    for path in paths {
        if let Some(button) = button_from_path(&path.to_string_lossy()) {
            entries.push(Entry { button, store:false, selected:false });
        }
    }
    let mut warning = String::new();
    let ps = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_default()).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let output = std::process::Command::new(ps).creation_flags(0x08000000)
        .args(["-NoProfile","-NonInteractive","-Command",r#"$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); Get-StartApps | Where-Object { $_.AppID -match '^[^!\\/\s]+_[a-zA-Z0-9]{13}![^!\\/\s]+$' } | ForEach-Object { [Console]::WriteLine($_.AppID + [char]9 + $_.Name) }"#]).output();
    match output {
        Ok(out) if out.status.success() => for line in String::from_utf8_lossy(&out.stdout).lines() {
            if let Some((id, name)) = line.split_once('\t') {
                let mut button = empty_button();
                button.label = name.trim().to_owned();
                button.target = format!(r"shell:AppsFolder\{id}");
                entries.push(Entry { button, store:true, selected:false });
            }
        },
        _ => warning = "商店应用读取失败，已列出开始菜单结果。".into()
    }
    entries.sort_by_cached_key(|e| e.button.label.to_lowercase());
    let mut keys = HashSet::new();
    entries.retain(|e| keys.insert(LaunchKey::from(&e.button)));
    (entries, warning)
}

struct Draft {
    entries: Vec<Entry>,
    groups: Vec<GroupConfig>,
    locations: HashMap<LaunchKey, Vec<usize>>,
    warning: String,
}

impl Draft {
    fn new(groups: Vec<GroupConfig>) -> Self {
        let mut locations: HashMap<_, Vec<_>> = HashMap::new();
        for (index, group) in groups.iter().enumerate() {
            for button in &group.buttons {
                let indices = locations.entry(LaunchKey::from(button)).or_default();
                if indices.last() != Some(&index) {
                    indices.push(index);
                }
            }
        }
        Self { entries: Vec::new(), groups, locations, warning: String::new() }
    }

    fn locations(&self, entry: &Entry) -> &[usize] {
        self.locations.get(&LaunchKey::from(&entry.button)).map_or(&[], Vec::as_slice)
    }

    fn selected(&self, target: usize) -> impl Iterator<Item = (&ButtonConfig, bool)> {
        self.entries.iter().filter(|entry| entry.selected).map(move |entry| {
            (&entry.button, self.locations(entry).contains(&target))
        })
    }
}

fn undo_allowed(groups: &[GroupConfig], index: usize, saved: &GroupConfig, created: bool) -> bool {
    // A newly created group can be removed safely while it remains last.
    groups.get(index) == Some(saved) && (!created || (index > 0 && index + 1 == groups.len()))
}

fn refresh(w:&ImportWindow, d:&Draft) {
    let target = w.get_group_index() as usize;
    let group = d.groups.get(target);
    w.set_new_group(group.is_none());
    let name = w.get_new_name();
    let valid = group.is_some() || (!name.trim().is_empty() && !d.groups.iter().any(|g| g.name.to_lowercase()==name.trim().to_lowercase()));
    let examples = group.map(|g| format!("{} 个已有入口　{}",g.buttons.len(),g.buttons.iter().take(4).map(|b| b.label.as_str()).collect::<Vec<_>>().join("、"))).unwrap_or_else(|| "确认添加时创建新组".into());
    w.set_examples(examples.into());
    let query = w.get_query().to_lowercase();
    let mut rows = Vec::new();
    let (skipped, added): (Vec<_>, Vec<_>) = d.selected(target).partition(|(_, exists)| *exists);
    let added: Vec<_> = added.into_iter().map(|(b, _)| b.label.as_str()).collect();
    let skipped: Vec<_> = skipped.into_iter().map(|(b, _)| b.label.as_str()).collect();
    for (key, e) in d.entries.iter().enumerate() {
        if (w.get_only_selected() && !e.selected) || (w.get_source()==1 && e.store) || (w.get_source()==2 && !e.store) || !e.button.label.to_lowercase().contains(query.trim()) { continue; }
        let locations = d.locations(e);
        let place = if locations.contains(&target) {
            " · 本组已有".into()
        } else {
            locations.first().map(|&i| format!(" · 已在{}", d.groups[i].name)).unwrap_or_default()
        };
        rows.push(ImportRow {key:key as i32,name:e.button.label.as_str().into(), selected:e.selected, detail:format!("{}{place}",if e.store {"商店"} else {"开始菜单"}).into()});
    }
    let group_name = group.map(|g|g.name.as_str()).unwrap_or(name.trim());
    let status = if !valid { "请输入未被使用的分组名称。".to_owned() } else { format!("找到 {} 个应用，当前显示 {} 个。已选 {} 个，将添加 {} 个，跳过 {} 个。{}", d.entries.len(), rows.len(), added.len()+skipped.len(), added.len(), skipped.len(),d.warning) };
    w.set_rows(ModelRc::new(VecModel::from(rows)));
    w.set_status(status.into());
    w.set_ready(valid && !added.is_empty());
    w.set_summary(format!("{}「{}」　{} → {} 个入口\n\n添加 {} 个\n{}\n\n跳过本组已有 {} 个\n{}",if group.is_some() {"目标分组"}else{"新建分组"},group_name,group.map_or(0,|g|g.buttons.len()),group.map_or(0,|g|g.buttons.len())+added.len(),added.len(),added.join("\n"),skipped.len(),skipped.join("、")).into());
}

pub(super) fn bind(panel:&MainPanel, app:&Rc<RefCell<AppConfig>>) {
    let slot: Rc<RefCell<Option<ImportWindow>>> = Default::default();
    let app=app.clone();
    let panel_ref=panel.as_weak();
    panel.on_import_apps(move |index| {
        if let Some(w)=slot.borrow().as_ref() {
            if let Some(h)=hwnd_of_window(w.window()) { zaplaunch_sys::restore_window(h); zaplaunch_sys::tray::force_foreground(h); }
            return;
        }
        let Ok(w)=ImportWindow::new() else { return };
        icon_scaling::bind(w.global::<zaplaunch_ui::IconRenderer>());
        w.global::<Palette>().set_dark(resolve_dark(&app.borrow()));
        let drag = w.as_weak();
        w.on_drag_start(move || {
            if let Some(hwnd) = drag.upgrade().and_then(|w| hwnd_of_window(w.window())) {
                zaplaunch_sys::drag_window(hwnd);
            }
        });
        let groups=app.borrow().groups.clone();
        let names=groups.iter().map(|g|g.name.as_str().into()).chain(std::iter::once("＋ 新建分组".into())).collect::<Vec<_>>();
        w.set_groups(ModelRc::new(VecModel::from(names)));
        w.set_group_index(index);
        let draft=Rc::new(RefCell::new(Draft::new(groups)));
        refresh(&w,&draft.borrow());
        w.set_status("正在读取本机开始菜单和商店应用…".into());
        let weak=w.as_weak(); let d=draft.clone();
        w.on_update_view(move || { if let Some(w)=weak.upgrade(){refresh(&w,&d.borrow())} });
        let weak=w.as_weak(); let d=draft.clone();
        w.on_toggle(move |key| {if let Some(w)=weak.upgrade(){let mut d=d.borrow_mut(); if let Some(e)=d.entries.get_mut(key as usize){e.selected=!e.selected;} refresh(&w,&d);} });
        let weak=w.as_weak();
        w.on_back(move || { if let Some(w)=weak.upgrade(){w.set_stage(0);} });
        let weak=w.as_weak(); let hold=slot.clone();
        w.on_dismiss(move || {if let Some(w)=weak.upgrade(){close_child(&w,hold.clone());}});
        let weak=w.as_weak(); let hold=slot.clone();
        w.window().on_close_requested(move || {if let Some(w)=weak.upgrade(){if !w.get_busy(){close_child(&w,hold.clone());}} slint::CloseRequestResponse::KeepWindowShown});
        let weak=w.as_weak(); let d=draft.clone(); let cfg=app.clone(); let parent=panel_ref.clone();
        let saved_group: Rc<RefCell<Option<GroupConfig>>> = Default::default();
        let undo_group=saved_group.clone(); let undo_draft=d.clone(); let undo_cfg=cfg.clone(); let undo_parent=parent.clone(); let undo_win=weak.clone();
        w.on_undo(move || {
            let Some(w)=undo_win.upgrade() else{return};
            let saved=undo_group.borrow(); let Some(saved)=saved.as_ref() else{return};
            let i=w.get_group_index() as usize;
            let original = undo_draft.borrow().groups.get(i).cloned();
            let created = original.is_none();
            if !undo_allowed(&undo_cfg.borrow().groups, i, saved, created) {
                w.set_status("目标组或分组顺序已变化，无法安全撤销。".into());
                return;
            }
            let retained = original.as_ref().map_or(0, |group| group.buttons.len());
            let weak=w.as_weak(); let parent=undo_parent.clone(); let cfg=undo_cfg.clone(); let d=undo_draft.clone();
            w.set_busy(true);
            commit_config(&undo_cfg, move |c| {
                if let Some(original)=original { c.groups[i]=original; } else { c.groups.remove(i); }
            },move |ok| {
                if ok {
                    remap_pending_buttons(|group, button| {
                        (group != i || button < retained).then_some((group, button))
                    });
                }
                if let Some(w)=weak.upgrade(){
                    w.set_busy(false);
                    if ok {
                        if let Some(p)=parent.upgrade(){sync_groups(&p,&cfg.borrow()); p.set_current_group(p.get_current_group().min(cfg.borrow().groups.len() as i32-1)); refresh_current(&parent,&cfg);}
                        w.set_stage(0);refresh(&w,&d.borrow());w.set_status("已撤销，保留本次勾选。".into());
                    }
                }
            });
        });
        w.on_proceed(move || {
            let Some(w)=weak.upgrade() else{return};
            if !w.get_ready() || w.get_busy(){return}
            if w.get_stage()==0 {w.set_stage(1);return}
            let draft=d.borrow();
            if cfg.borrow().groups != draft.groups {w.set_status("分组内容已变化，请关闭并重新打开添加窗口。".into()); w.set_ready(false);return}
            let index=w.get_group_index() as usize;
            let buttons: Vec<_> = draft.selected(index)
                .filter(|(_, exists)| !exists)
                .map(|(button, _)| button.clone())
                .collect();
            let name=w.get_new_name().trim().to_owned();
            w.set_busy(true);
            let weak=w.as_weak(); let parent=parent.clone(); let app=cfg.clone(); let saved_group=saved_group.clone();
            commit_config(&cfg, move |c| {
                if let Some(g)=c.groups.get_mut(index){g.buttons.extend(buttons)} else {c.groups.push(GroupConfig{name,buttons})}
            },move |ok| {
                if ok {*saved_group.borrow_mut()=app.borrow().groups.get(index).cloned(); if let Some(p)=parent.upgrade(){sync_groups(&p,&app.borrow());p.set_current_group(index as i32);refresh_current(&parent,&app);} }
                if let Some(w)=weak.upgrade(){w.set_busy(false);if ok{w.set_stage(2);w.set_status("已保存到分组。".into());}}
            });
        });
        let (tx,rx)=std::sync::mpsc::channel();
        std::thread::spawn(move || {let _=tx.send(discover());});
        fn poll(w:Weak<ImportWindow>,draft:Rc<RefCell<Draft>>,rx:std::sync::mpsc::Receiver<(Vec<Entry>,String)>) {
            let Some(window)=w.upgrade() else{return};
            match rx.try_recv(){
                Ok((entries,warning))=>{let mut d=draft.borrow_mut();d.entries=entries;d.warning=warning;refresh(&window,&d);}
                Err(std::sync::mpsc::TryRecvError::Empty)=>defer(100,move ||poll(w,draft,rx)),
                Err(_)=>window.set_status("应用读取失败，请重新打开。".into())
            }
        }
        poll(w.as_weak(),draft,rx);
        if w.show().is_ok() {
            center_on_parent(&w, &panel_ref);
            let appearance = w.as_weak();
            defer(50, move || {
                if let Some(w) = appearance.upgrade().filter(|w| w.window().is_visible()) {
                    w.window().with_winit_window(|window| window.set_undecorated_shadow(true));
                    if let Some(hwnd) = hwnd_of_window(w.window()) {
                        zaplaunch_sys::round_window_corners(hwnd);
                    }
                    request_full_redraw(w.window());
                }
            });
            if let Some(hwnd) = hwnd_of_window(w.window()) {
                zaplaunch_sys::tray::force_foreground(hwnd);
            } else {
                let weak = w.as_weak();
                defer(30, move || {
                    if let Some(w) = weak.upgrade().filter(|w| w.window().is_visible()) {
                        if let Some(hwnd) = hwnd_of_window(w.window()) {
                            zaplaunch_sys::tray::force_foreground(hwnd);
                        }
                    }
                });
            }
            *slot.borrow_mut() = Some(w);
        }
    });
}
