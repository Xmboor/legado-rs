# -*- coding: utf-8 -*-
# 修复 gui.rs：
# 1) 删除旧的 pick_file_json（内联 PowerShell 版）
# 2) 新增通用 pick_file(title, filter)
# 3) 修正背景绘制参数顺序（id, rect, uv, tint）
# 4) dav_cfg 计算移到结构体字面量之前
import io

p = 'src/gui.rs'
s = io.open(p, encoding='utf-8').read()

# ---------- 1) 删除旧 pick_file_json ----------
old_block = '''/// 原生文件选择框（PowerShell WinForms，零依赖；非 Windows 返回 None）
pub(crate) fn pick_file_json() -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    {
        let cmd = "Add-Type -AssemblyName System.Windows.Forms;                    $d = New-Object System.Windows.Forms.OpenFileDialog;                    $d.Title = '选择书源/规则 JSON 文件';                    $d.Filter = 'JSON 文件|*.json|文本文件|*.txt|所有文件|*.*';                    if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { $d.FileName }";
        // CREATE_NO_WINDOW(0x08000000)：powershell 是控制台程序，
        // 不加这个标志会闪出一个命令窗口（用户反馈的问题）
        use std::os::windows::process::CommandExt;
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-STA", "-Command", cmd])
            .creation_flags(0x0800_0000)
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if text.is_empty() {
            None
        } else {
            Some(std::path::PathBuf::from(text))
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (title, filter);
        None
    }
}

'''
assert old_block in s, 'old pick_file_json block not found'
s = s.replace(old_block, '', 1)

# ---------- 2) 插入通用 pick_file ----------
new_pick_file = '''/// 原生文件选择框（PowerShell WinForms + CREATE_NO_WINDOW，不闪黑框）
pub(crate) fn pick_file(title: &str, filter: &str) -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    {
        let cmd = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \\
             $d = New-Object System.Windows.Forms.OpenFileDialog; \\
             $d.Title = \'{}\'; \\
             $d.Filter = \'{}\'; \\
             if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{ $d.FileName }}",
            title, filter
        );
        use std::os::windows::process::CommandExt;
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-STA", "-Command", &cmd])
            .creation_flags(0x0800_0000)
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if text.is_empty() {
            None
        } else {
            Some(std::path::PathBuf::from(text))
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (title, filter);
        None
    }
}

'''
anchor = 'pub(crate) fn pick_file_json() -> Option<std::path::PathBuf> {'
assert anchor in s, 'pick_file_json header not found'
s = s.replace(anchor, new_pick_file + anchor, 1)

# ---------- 3) 修正背景绘制 ----------
old_bg = '''                    if let Some(tex) = tex_opt {
                        let a = (self.settings.bg_alpha * 255.0).clamp(0.0, 255.0) as u8;
                        ui.painter().image(
                            bg_rect,
                            tex.uv(),
                            bg_rect.size(),
                            egui::Color32::from_white_alpha(a),
                        );
                    } else {
                        self.load_bg_texture(p);
                    }'''
new_bg = '''                    if let Some(tex) = tex_opt {
                        let a = (self.settings.bg_alpha * 255.0).clamp(0.0, 255.0) as u8;
                        ui.painter().image(
                            tex.id(),
                            bg_rect,
                            egui::Rect::from_min_max(
                                egui::pos2(0.0, 0.0),
                                egui::pos2(1.0, 1.0),
                            ),
                            egui::Color32::from_white_alpha(a),
                        );
                    } else {
                        self.load_bg_texture(p);
                    }'''
if old_bg in s:
    s = s.replace(old_bg, new_bg, 1)
    print('bg draw fixed')
else:
    print('bg draw already correct, skipped')

# ---------- 4) dav_cfg 移到字面量外 ----------
old_dav = '''            dav_cfg: store
                .get_raw(KV, "webdav_cfg")
                .ok()
                .flatten()
                .and_then(|j| serde_json::from_str(&j).ok())
                .unwrap_or_default(),'''
new_dav = '''            dav_cfg: dav_cfg_loaded,'''
assert old_dav in s, 'dav_cfg inline expr not found'
s = s.replace(old_dav, new_dav, 1)

# 在字面量之前计算 dav_cfg
old_before_literal = '''        let mut app = App {'''
new_before_literal = '''        let dav_cfg_loaded: crate::webdav::WebDavConfig = store
            .get_raw(KV, "webdav_cfg")
            .ok()
            .flatten()
            .and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or_default();
        let mut app = App {'''
assert old_before_literal in s, 'App literal not found'
s = s.replace(old_before_literal, new_before_literal, 1)

io.open(p, 'w', encoding='utf-8').write(s)
print('gui.rs repaired OK')
