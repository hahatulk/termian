use crate::profile::{MonitorMode, Profile};
use anyhow::{ensure, Context, Result};
#[cfg(not(target_os = "android"))]
use display_info::DisplayInfo;

#[repr(C)]
pub struct Monitor {
    pub left: i32,
    pub top: i32,
    right: i32,
    bottom: i32,
}

pub struct Layout {
    pub width: u16,
    pub height: u16,
    pub monitors: Vec<Monitor>,
}

#[derive(Clone, Copy)]
pub struct Display {
    pub id: u32,
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
}

#[cfg(not(target_os = "android"))]
pub fn displays() -> Result<Vec<Display>> {
    Ok(DisplayInfo::all()?
        .into_iter()
        .enumerate()
        .map(|(index, display)| {
            #[cfg(windows)]
            let id = windows_id(&display).unwrap_or(u32::MAX - index as u32);
            #[cfg(not(windows))]
            let id = index as u32;
            Display {
                id,
                left: display.x,
                top: display.y,
                width: display.width,
                height: display.height,
                primary: display.is_primary,
            }
        })
        .collect())
}

#[cfg(windows)]
fn windows_id(display: &DisplayInfo) -> Option<u32> {
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplayDevicesW, GetMonitorInfoW, DISPLAY_DEVICEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP,
        MONITORINFOEXW,
    };

    let mut info: MONITORINFOEXW = unsafe { std::mem::zeroed() };
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if unsafe { GetMonitorInfoW(display.raw_handle.0 as _, &mut info.monitorInfo) } == 0 {
        return None;
    }
    for index in 0.. {
        let mut device: DISPLAY_DEVICEW = unsafe { std::mem::zeroed() };
        device.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
        if unsafe { EnumDisplayDevicesW(std::ptr::null(), index, &mut device, 0) } == 0 {
            return None;
        }
        if device.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP != 0
            && device.DeviceName == info.szDevice
        {
            return Some(index);
        }
    }
    None
}

pub fn layout(profile: &Profile) -> Result<Layout> {
    if profile.monitor_mode == MonitorMode::Logical {
        let displays: Vec<_> = (0..profile.monitors)
            .map(|i| Display {
                id: i.into(),
                left: i32::from(i * profile.width),
                top: 0,
                width: profile.width.into(),
                height: profile.height.into(),
                primary: i == 0,
            })
            .collect();
        return build_layout(&displays);
    }
    #[cfg(target_os = "android")]
    anyhow::bail!("Select logical monitors.");
    #[cfg(not(target_os = "android"))]
    physical_layout(
        profile,
        displays().context("Could not read the local displays.")?,
    )
}

#[cfg(not(target_os = "android"))]
fn physical_layout(profile: &Profile, mut displays: Vec<Display>) -> Result<Layout> {
    if profile.monitor_mode == MonitorMode::SelectedPhysical {
        let selected = profile
            .selected_monitors
            .iter()
            .map(|id| {
                displays
                    .iter()
                    .find(|display| display.id == *id)
                    .copied()
                    .with_context(|| format!("Local monitor {id} is not available."))
            })
            .collect::<Result<Vec<_>>>()?;
        build_layout(&selected)
    } else {
        displays.sort_by_key(|display| (!display.primary, display.id));
        build_layout(&displays)
    }
}

fn build_layout(displays: &[Display]) -> Result<Layout> {
    ensure!(
        (1..=16).contains(&displays.len()),
        "Select between 1 and 16 monitors."
    );
    let mut monitors = Vec::with_capacity(displays.len());
    let first = &displays[0];
    for display in displays {
        ensure!(
            (200..=8192).contains(&display.width) && (200..=8192).contains(&display.height),
            "Monitor dimensions exceed the supported range."
        );
        let left = i32::try_from(i64::from(display.left) - i64::from(first.left))?;
        let top = i32::try_from(i64::from(display.top) - i64::from(first.top))?;
        monitors.push(Monitor {
            left,
            top,
            right: left
                .checked_add(display.width as i32 - 1)
                .context("Monitor layout is too wide.")?,
            bottom: top
                .checked_add(display.height as i32 - 1)
                .context("Monitor layout is too tall.")?,
        });
    }
    let width = i64::from(monitors.iter().map(|monitor| monitor.right).max().unwrap())
        - i64::from(monitors.iter().map(|monitor| monitor.left).min().unwrap())
        + 1;
    let height = i64::from(monitors.iter().map(|monitor| monitor.bottom).max().unwrap())
        - i64::from(monitors.iter().map(|monitor| monitor.top).min().unwrap())
        + 1;
    let width = u16::try_from(width).context("Desktop is too wide.")?;
    let height = u16::try_from(height).context("Desktop is too tall.")?;
    ensure!(
        u32::from(width) * u32::from(height) <= 16_777_216,
        "Desktop size exceeds the supported range."
    );
    let mut adjacent = vec![Vec::new(); monitors.len()];
    for (i, a) in monitors.iter().enumerate() {
        for (j, b) in monitors.iter().enumerate().take(i) {
            let horizontal = a.left.max(b.left) <= a.right.min(b.right);
            let vertical = a.top.max(b.top) <= a.bottom.min(b.bottom);
            ensure!(!horizontal || !vertical, "Selected monitors overlap.");
            if (horizontal && (a.top.max(b.top) - a.bottom.min(b.bottom) == 1))
                || (vertical && (a.left.max(b.left) - a.right.min(b.right) == 1))
            {
                adjacent[i].push(j);
                adjacent[j].push(i);
            }
        }
    }
    let mut visited = vec![false; monitors.len()];
    let mut pending = vec![0];
    visited[0] = true;
    while let Some(i) = pending.pop() {
        for &j in &adjacent[i] {
            if !visited[j] {
                visited[j] = true;
                pending.push(j);
            }
        }
    }
    ensure!(
        visited.into_iter().all(|v| v),
        "Selected monitors must share edges."
    );
    Ok(Layout {
        width,
        height,
        monitors,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_physical_displays_use_their_local_geometry() {
        let displays = vec![
            Display {
                id: 0,
                left: 0,
                top: 0,
                width: 1920,
                height: 1080,
                primary: true,
            },
            Display {
                id: 1,
                left: -1920,
                top: 0,
                width: 1920,
                height: 1080,
                primary: false,
            },
            Display {
                id: 2,
                left: 0,
                top: 1080,
                width: 1920,
                height: 1080,
                primary: false,
            },
        ];
        let mut profile = Profile {
            monitor_mode: MonitorMode::AllPhysical,
            ..Profile::default()
        };
        let layout = physical_layout(&profile, displays.clone()).unwrap();
        assert_eq!((layout.width, layout.height), (3840, 2160));
        assert_eq!(layout.monitors.len(), 3);

        profile.monitor_mode = MonitorMode::SelectedPhysical;
        profile.selected_monitors = vec![2, 0, 1];
        let layout = physical_layout(&profile, displays.clone()).unwrap();
        let monitors = layout.monitors;
        assert_eq!((monitors[0].left, monitors[0].top), (0, 0));
        assert_eq!((monitors[2].left, monitors[2].top), (-1920, -1080));

        profile.selected_monitors = vec![1, 2];
        assert!(physical_layout(&profile, displays.clone()).is_err());
        profile.selected_monitors = vec![0, 3];
        assert!(physical_layout(&profile, displays).is_err());
    }
}
