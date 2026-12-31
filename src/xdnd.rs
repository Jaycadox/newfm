//! Outbound Xdnd for GPUI's receive-only X11 backend. A short-lived,
//! unmapped selection owner handles X round trips away from the UI thread.
use anyhow::Result;
use gpui::FileDragPaths;
use std::{
    sync::mpsc::{self, RecvTimeoutError},
    time::{Duration, Instant},
};
use x11rb::{
    connection::Connection,
    protocol::{Event, xproto::*},
    wrapper::ConnectionExt as _,
};

x11rb::atom_manager! {
    Atoms: Cookie {
        XdndAware, XdndEnter, XdndLeave, XdndPosition, XdndStatus,
        XdndDrop, XdndFinished, XdndSelection, XdndActionCopy,
        TARGETS, UriList: b"text/uri-list",
    }
}

enum Action {
    Motion,
    Release,
}
pub struct Export(mpsc::Sender<Action>);
impl Export {
    pub fn start(files: FileDragPaths) -> Self {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            if let Err(e) = serve(files, rx) {
                eprintln!("X11 file drag: {e}");
            }
        });
        Self(tx)
    }
    pub fn motion(&self) {
        let _ = self.0.send(Action::Motion);
    }
    pub fn release(self) {
        let _ = self.0.send(Action::Release);
    }
}

fn destination(c: &impl Connection, root: Window, aware: Atom) -> Result<(Window, u32, u32)> {
    let pointer = c.query_pointer(root)?.reply()?;
    let coords = ((pointer.root_x as u16 as u32) << 16) | pointer.root_y as u16 as u32;
    let mut child = pointer.child;
    // A reparenting WM surrounds the application with its own frame.
    for _ in 0..16 {
        if child == 0 {
            break;
        }
        let prop = c
            .get_property(false, child, aware, AtomEnum::ATOM, 0, 1)?
            .reply()?;
        if let Some(v) = prop.value32().and_then(|mut v| v.next())
            && v >= 3
        {
            return Ok((child, v.min(5), coords));
        }
        child = c
            .translate_coordinates(root, child, pointer.root_x, pointer.root_y)?
            .reply()?
            .child;
    }
    Ok((0, 0, coords))
}

fn serve(files: FileDragPaths, rx: mpsc::Receiver<Action>) -> Result<()> {
    let mut data = String::new();
    for (p, _) in files.entries() {
        let uri = url::Url::from_file_path(p).map_err(|_| anyhow::anyhow!("Invalid file path"))?;
        data.push_str(uri.as_str());
        data.push_str("\r\n");
    }
    let (c, screen) = x11rb::connect(None)?;
    let root = c.setup().roots[screen].root;
    let a = Atoms::new(&c)?.reply()?;
    let owner = c.generate_id()?;
    c.create_window(
        0,
        owner,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        0,
        &Default::default(),
    )?;
    c.set_selection_owner(owner, a.XdndSelection, x11rb::CURRENT_TIME)?;
    let send = |target: Window, kind, fields: [u32; 4]| -> Result<()> {
        let [b, d, e, f] = fields;
        let msg = ClientMessageEvent::new(32, target, kind, [owner, b, d, e, f]);
        c.send_event(false, target, EventMask::NO_EVENT, msg)?;
        c.flush()?;
        Ok(())
    };
    let mut target = 0;
    let mut accepted = None;
    let mut released = None;
    let mut dropped = false;
    loop {
        while let Some(event) = c.poll_for_event()? {
            match event {
                Event::ClientMessage(msg) if msg.data.as_data32()[0] == target => {
                    if msg.type_ == a.XdndStatus {
                        accepted = Some(msg.data.as_data32()[1] & 1 != 0);
                    } else if msg.type_ == a.XdndFinished && dropped {
                        return Ok(());
                    }
                }
                Event::SelectionClear(_) => return Ok(()),
                Event::SelectionRequest(r) if r.selection == a.XdndSelection => {
                    let mut property = if r.property == 0 {
                        r.target
                    } else {
                        r.property
                    };
                    if r.target == a.UriList {
                        // Keep individual requests below the X11 request limit.
                        for (i, bytes) in data.as_bytes().chunks(64 * 1024).enumerate() {
                            let mode = if i == 0 {
                                PropMode::REPLACE
                            } else {
                                PropMode::APPEND
                            };
                            c.change_property8(mode, r.requestor, property, r.target, bytes)?;
                        }
                    } else if r.target == a.TARGETS {
                        c.change_property32(
                            PropMode::REPLACE,
                            r.requestor,
                            property,
                            AtomEnum::ATOM,
                            &[a.TARGETS, a.UriList],
                        )?;
                    } else {
                        property = 0;
                    }
                    c.send_event(
                        false,
                        r.requestor,
                        EventMask::NO_EVENT,
                        SelectionNotifyEvent {
                            response_type: SELECTION_NOTIFY_EVENT,
                            sequence: 0,
                            time: r.time,
                            requestor: r.requestor,
                            selection: r.selection,
                            target: r.target,
                            property,
                        },
                    )?;
                    c.flush()?;
                }
                _ => {}
            }
        }
        if let Some(at) = released {
            if !dropped {
                if accepted == Some(true) {
                    send(target, a.XdndDrop, [0; 4])?;
                    dropped = true;
                } else if accepted == Some(false)
                    || Instant::now().duration_since(at) > Duration::from_millis(500)
                {
                    return send(target, a.XdndLeave, [0; 4]);
                }
            }
            if Instant::now().duration_since(at) > Duration::from_secs(5) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(5));
            continue;
        }
        match rx.recv_timeout(Duration::from_millis(10)) {
            Ok(Action::Motion) => {
                // Only the current pointer position matters, even if the X server
                // is slower than the input device. Preserve the release signal.
                let releasing = rx.try_iter().any(|a| matches!(a, Action::Release));
                let (next, version, coords) = destination(&c, root, a.XdndAware)?;
                if next != target {
                    if target != 0 {
                        send(target, a.XdndLeave, [0; 4])?;
                    }
                    target = next;
                    accepted = None;
                    if target != 0 {
                        send(target, a.XdndEnter, [version << 24, a.UriList, 0, 0])?;
                    }
                }
                if target != 0 {
                    send(target, a.XdndPosition, [0, coords, 0, a.XdndActionCopy])?;
                }
                if releasing {
                    if target == 0 {
                        return Ok(());
                    }
                    released = Some(Instant::now());
                }
            }
            Ok(Action::Release) => {
                if target == 0 {
                    return Ok(());
                }
                released = Some(Instant::now());
            }
            Err(RecvTimeoutError::Disconnected) => {
                if target != 0 {
                    send(target, a.XdndLeave, [0; 4])?;
                }
                return Ok(());
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}
