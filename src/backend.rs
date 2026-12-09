use std::cell::Cell;
use std::fmt;
use std::path::Path;
use std::sync::mpsc;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{Builder, JoinHandle};
use std::time::Duration;

use log::{debug, info};

use crate::com::{Com, Event as ComEvent};
use crate::common::access_point::Connector;
use crate::common::jsonrpc;
use crate::event::{
    About, AudioState, Connection, Event, File, FileSync, Heap, Memory, Network, SPIFlash, TagSync,
};
use crate::files::FileView;
use crate::json::{self, Handler, Message, Notification, Response};
use crate::sync::{FileSyncState, SyncFiles, SyncTags, TagSyncState};
use crate::tags::TagView;
use crate::{Error, Result};

pub struct Backend {
    handle: Option<JoinHandle<()>>,
    cmd: Sender<Command>,
    evt: Sender<Event>,
    receiver: Cell<Option<Receiver<Event>>>,
    shared: Arc<(Mutex<SharedData>, Condvar)>,
    fileview: Arc<Mutex<FileView>>,
    tagview: Arc<Mutex<TagView>>,
}

#[derive(Debug)]
pub enum ChangeDirection<'a> {
    ToRoot,
    ToParent,
    ToChild(&'a str),
}

#[derive(Debug, Clone)]
pub enum FileViewContent {
    Folders {
        list: Vec<String>,
        playing: Option<usize>,
    },
    Files {
        cover: Option<Element>,
        list: Vec<Element>,
        playing: Option<usize>,
    },
}

#[derive(Debug, Clone)]
pub enum TagViewContent {
    Genres {
        list: Vec<String>,
        playing: Option<usize>,
    },
    Artists {
        list: Vec<String>,
        playing: Option<usize>,
    },
    Albums {
        list: Vec<String>,
        playing: Option<usize>,
    },
    Tracks {
        list: Vec<Element>,
        playing: Option<usize>,
    },
}

#[derive(Debug, Clone)]
pub struct Element {
    pub name: String,
    pub file: String,
}

#[derive(Debug, Clone)]
pub struct Tag {
    pub genre: String,
    pub artist: String,
    pub album: String,
    pub title: String,
    pub date: Option<u16>,
    pub track: u16,
    pub duration: u16,
}

enum Command {
    GetAccessPointMode,
    SetAccessPointMode(bool),
    GetInfoConnection,
    GetInfoAbout,
    GetInfoMemory,
    GetInfoSPIFlash,
    GetWiFiScanResult,
    GetWiFiNetworkList,
    SetWiFiNetwork {
        ssid: String,
        key: String,
    },
    DeleteWiFiNetwork {
        ssid: String,
    },
    PlayTrack {
        file: String,
    },
    Stop,
    Pause,
    SetVolume {
        relative: u16,
        left: i32,
        right: i32,
    },
    Quit,
}

#[derive(Default)]
struct SharedData {
    connected: bool,
    ap_mode: bool,
    filesync: bool,
    tagsync: Option<String>,
    current_track: Option<String>,
}

impl Backend {
    pub fn new(cache_dir: Option<&Path>) -> Self {
        let (cmd, rx) = mpsc::channel();
        let (tx, receiver) = mpsc::channel();
        let evt = tx.clone();
        let receiver = Cell::new(Some(receiver));
        let shared = Arc::new((Mutex::new(SharedData::default()), Condvar::new()));
        let fileview = Arc::new(Mutex::new(FileView::new(cache_dir)));
        let tagview = Arc::new(Mutex::new(TagView::new(cache_dir)));
        let handle = {
            let shared_thread = shared.clone();
            let fileview_thread = fileview.clone();
            let tagview_thread = tagview.clone();
            Builder::new()
                .name("audio:backend".into())
                .spawn(move || Self::thread(tx, rx, shared_thread, fileview_thread, tagview_thread))
                .unwrap()
        };
        Self {
            handle: Some(handle),
            cmd,
            evt,
            receiver,
            shared,
            fileview,
            tagview,
        }
    }

    pub fn receiver(&self) -> Option<Receiver<Event>> {
        self.receiver.take()
    }

    pub fn get_access_point_mode(&self) -> bool {
        let (mutex, cvar) = &*self.shared;
        let mut data = mutex.lock().unwrap();
        self.cmd.send(Command::GetAccessPointMode).unwrap();
        data = cvar.wait(data).unwrap();
        data.ap_mode
    }

    pub fn set_access_point_mode(&self, auto: bool) {
        self.cmd.send(Command::SetAccessPointMode(auto)).unwrap();
    }

    pub fn get_info_connection(&self) {
        // TODO macro(GetInfoConnection, InfoConnection)
        let (mutex, _) = &*self.shared;
        let data = mutex.lock().unwrap();
        if data.connected {
            self.cmd.send(Command::GetInfoConnection).unwrap();
        } else {
            self.evt.send(Event::Error(Error::NotConnected)).unwrap();
        }
    }

    pub fn get_info_about(&self) {
        let (mutex, _) = &*self.shared;
        let data = mutex.lock().unwrap();
        if data.connected {
            self.cmd.send(Command::GetInfoAbout).unwrap();
        } else {
            self.evt.send(Event::Error(Error::NotConnected)).unwrap();
        }
    }

    pub fn get_info_memory(&self) {
        let (mutex, _) = &*self.shared;
        let data = mutex.lock().unwrap();
        if data.connected {
            self.cmd.send(Command::GetInfoMemory).unwrap();
        } else {
            self.evt.send(Event::Error(Error::NotConnected)).unwrap();
        }
    }

    pub fn get_info_spiflash(&self) {
        let (mutex, _) = &*self.shared;
        let data = mutex.lock().unwrap();
        if data.connected {
            self.cmd.send(Command::GetInfoSPIFlash).unwrap();
        } else {
            self.evt.send(Event::Error(Error::NotConnected)).unwrap();
        }
    }

    pub fn get_wifi_scan_result(&self) {
        let (mutex, _) = &*self.shared;
        let data = mutex.lock().unwrap();
        if data.connected {
            self.cmd.send(Command::GetWiFiScanResult).unwrap();
        } else {
            self.evt.send(Event::Error(Error::NotConnected)).unwrap();
        }
    }

    pub fn get_wifi_network_list(&self) {
        let (mutex, _) = &*self.shared;
        let data = mutex.lock().unwrap();
        if data.connected {
            self.cmd.send(Command::GetWiFiNetworkList).unwrap();
        } else {
            self.evt.send(Event::Error(Error::NotConnected)).unwrap();
        }
    }

    pub fn set_wifi_network(&self, ssid: String, key: String) {
        let (mutex, _) = &*self.shared;
        let data = mutex.lock().unwrap();
        if data.connected {
            self.cmd
                .send(Command::SetWiFiNetwork { ssid, key })
                .unwrap();
        } else {
            self.evt.send(Event::Error(Error::NotConnected)).unwrap();
        }
    }

    pub fn delete_wifi_network(&self, ssid: String) {
        let (mutex, _) = &*self.shared;
        let data = mutex.lock().unwrap();
        if data.connected {
            self.cmd.send(Command::DeleteWiFiNetwork { ssid }).unwrap();
        } else {
            self.evt.send(Event::Error(Error::NotConnected)).unwrap();
        }
    }

    pub fn sync_files(&self) {
        let (mutex, _) = &*self.shared;
        let mut data = mutex.lock().unwrap();
        if !data.connected {
            self.evt.send(Event::Error(Error::NotConnected)).unwrap();
        } else if data.filesync || data.tagsync.is_some() {
            self.evt.send(Event::Error(Error::Busy)).unwrap();
        } else {
            data.filesync = true;
            self.evt.send(Event::FileSync(FileSync::Started)).unwrap();
        }
    }

    pub fn files_synced(&self) -> bool {
        let f = self.fileview.lock().unwrap();
        !f.prefix().is_empty()
    }

    pub fn sync_tags(&self) {
        let (mutex, _) = &*self.shared;
        let mut data = mutex.lock().unwrap();
        if !data.connected {
            self.evt.send(Event::Error(Error::NotConnected)).unwrap();
        } else if data.filesync || data.tagsync.is_some() {
            self.evt.send(Event::Error(Error::Busy)).unwrap();
        } else {
            let f = self.fileview.lock().unwrap();
            match f.current_with_prefix() {
                Ok(dir) => {
                    data.tagsync = Some(dir);
                    self.evt.send(Event::TagSync(TagSync::Started)).unwrap();
                }
                Err(e) => self.evt.send(Event::Error(e)).unwrap(),
            }
        }
    }

    pub fn tags_synced(&self) -> bool {
        let t = self.tagview.lock().unwrap();
        !t.is_empty()
    }

    pub fn fileview_current(&self) -> Vec<String> {
        let f = self.fileview.lock().unwrap();
        let mut current: Vec<String> = f.current().split('/').map(ToOwned::to_owned).collect();
        current.remove(0);
        current
    }

    pub fn fileview_change(&self, to: ChangeDirection) -> Result<()> {
        let mut f = self.fileview.lock().unwrap();
        f.change(to)
    }

    pub fn fileview_content(&self) -> FileViewContent {
        let (mutex, _) = &*self.shared;
        let data = mutex.lock().unwrap();
        let f = self.fileview.lock().unwrap();
        let mut content = f.content();
        if let Some(file) = &data.current_track {
            match &mut content {
                FileViewContent::Folders { list, playing } => {
                    if let Some(wo_pref) = file.strip_prefix(f.prefix())
                        && let Some(wo_curr) = wo_pref.strip_prefix(f.current())
                        && let Some(dir) = wo_curr.split('/').collect::<Vec<&str>>().get(1)
                    {
                        *playing = list.iter().position(|n| n == dir);
                    }
                }
                FileViewContent::Files { list, playing, .. } => {
                    *playing = list.iter().position(|t| &t.file == file);
                }
            }
        }
        content
    }

    pub fn fileview_sync(&self) -> bool {
        let (mutex, _) = &*self.shared;
        let data = mutex.lock().unwrap();
        let mut result = false;
        if let Some(track) = &data.current_track {
            let mut view = self.fileview.lock().unwrap();
            if let Some(t) = track.strip_prefix(view.prefix()) {
                view.change(ChangeDirection::ToRoot).unwrap();
                let dirs: Vec<&str> = t.split('/').collect();
                let dirs = &dirs[1..dirs.len() - 1];
                result = true;
                for d in dirs {
                    if view.change(ChangeDirection::ToChild(d)).is_err() {
                        result = false;
                    }
                }
            }
        }
        result
    }

    pub fn tagview_current(&self) -> Vec<String> {
        let t = self.tagview.lock().unwrap();
        t.current().clone()
    }

    pub fn tagview_change(&self, to: ChangeDirection) -> Result<()> {
        let mut t = self.tagview.lock().unwrap();
        t.change(to)
    }

    pub fn tagview_content(&self) -> TagViewContent {
        let (mutex, _) = &*self.shared;
        let data = mutex.lock().unwrap();
        let t = self.tagview.lock().unwrap();
        let current = t.current();
        let mut content = t.content();
        if let Some(file) = &data.current_track
            && let Some(tag) = t.tag(file)
        {
            match &mut content {
                TagViewContent::Genres { list, playing } => {
                    *playing = list.iter().position(|n| n == &tag.genre);
                }
                TagViewContent::Artists { list, playing } => {
                    *playing = list
                        .iter()
                        .position(|n| current[0] == tag.genre && n == &tag.artist);
                }
                TagViewContent::Albums { list, playing } => {
                    *playing = list.iter().position(|n| {
                        current[0] == tag.genre && current[1] == tag.artist && n == &tag.album
                    });
                }
                TagViewContent::Tracks { list, playing } => {
                    *playing = list.iter().position(|t| &t.file == file);
                }
            }
        }
        content
    }

    pub fn tagview_sync(&self) -> bool {
        let (mutex, _) = &*self.shared;
        let data = mutex.lock().unwrap();
        let mut result = false;
        if let Some(track) = &data.current_track {
            let mut view = self.tagview.lock().unwrap();
            if let Some(tag) = view.tag(track).cloned() {
                view.change(ChangeDirection::ToRoot).unwrap();
                result = !(view.change(ChangeDirection::ToChild(&tag.genre)).is_err()
                    || view.change(ChangeDirection::ToChild(&tag.artist)).is_err()
                    || view.change(ChangeDirection::ToChild(&tag.album)).is_err());
            }
        }
        result
    }

    pub fn tag(&self, file: &str) -> Option<Tag> {
        let t = self.tagview.lock().unwrap();
        t.tag(file).cloned()
    }

    pub fn play_track(&self, file: String) {
        let (mutex, _) = &*self.shared;
        let data = mutex.lock().unwrap();
        if data.connected {
            self.cmd.send(Command::PlayTrack { file }).unwrap();
        } else {
            self.evt.send(Event::Error(Error::NotConnected)).unwrap();
        }
    }

    pub fn stop(&self) {
        let (mutex, _) = &*self.shared;
        let data = mutex.lock().unwrap();
        if data.connected {
            self.cmd.send(Command::Stop).unwrap();
        } else {
            self.evt.send(Event::Error(Error::NotConnected)).unwrap();
        }
    }

    pub fn pause(&self) {
        let (mutex, _) = &*self.shared;
        let data = mutex.lock().unwrap();
        if data.connected {
            self.cmd.send(Command::Pause).unwrap();
        } else {
            self.evt.send(Event::Error(Error::NotConnected)).unwrap();
        }
    }

    pub fn set_volume(&self, relative: u16, value: i32) {
        let (mutex, _) = &*self.shared;
        let data = mutex.lock().unwrap();
        if data.connected {
            self.cmd
                .send(Command::SetVolume {
                    relative,
                    left: value,
                    right: value,
                })
                .unwrap();
        } else {
            self.evt.send(Event::Error(Error::NotConnected)).unwrap();
        }
    }

    fn thread(
        tx: Sender<Event>,
        rx: Receiver<Command>,
        shared: Arc<(Mutex<SharedData>, Condvar)>,
        fileview: Arc<Mutex<FileView>>,
        tagview: Arc<Mutex<TagView>>,
    ) {
        let com = Com::new();
        let json = Handler::default();
        let (mutex, cvar) = &*shared;
        let mut ap = None;
        let mut filesync = None;
        let mut tagsync = None;

        loop {
            if let Ok(cmd) = rx.try_recv() {
                match cmd {
                    Command::GetAccessPointMode => {
                        let mut data = mutex.lock().unwrap();
                        data.ap_mode = ap.is_some();
                        cvar.notify_one();
                    }
                    Command::SetAccessPointMode(auto) => {
                        if auto && ap.is_none() {
                            ap = Some(Connector::new(
                                "esp32-audio".to_owned(),
                                "secret-wifi-key".to_owned(),
                            ));
                        } else if !auto && ap.is_some() {
                            ap.take();
                        }
                    }
                    Command::GetInfoConnection => {
                        com.send(json.get_info_connection());
                    }
                    Command::GetInfoAbout => {
                        com.send(json.get_info_about());
                    }
                    Command::GetInfoMemory => {
                        com.send(json.get_info_memory());
                    }
                    Command::GetInfoSPIFlash => {
                        com.send(json.get_info_spiflash());
                    }
                    Command::GetWiFiScanResult => {
                        com.send(json.get_wifi_scan_result());
                    }
                    Command::GetWiFiNetworkList => {
                        com.send(json.get_wifi_network_list());
                    }
                    Command::SetWiFiNetwork { ssid, key } => {
                        com.send(json.set_wifi_network(&ssid, &key));
                    }
                    Command::DeleteWiFiNetwork { ssid } => {
                        com.send(json.delete_wifi_network(&ssid));
                    }
                    Command::PlayTrack { file } => {
                        com.send(json.play_track(&file));
                    }
                    Command::Stop => {
                        com.send(json.stop());
                    }
                    Command::Pause => {
                        com.send(json.pause());
                    }
                    Command::SetVolume {
                        relative,
                        left,
                        right,
                    } => {
                        com.send(json.set_volume(relative, left, right));
                    }
                    Command::Quit => {
                        debug!("quit received");
                        break;
                    }
                }
            }

            if let Ok(event) = com.recv_timeout(Duration::from_millis(10)) {
                match event {
                    ComEvent::Connected => {
                        info!("Connected!");
                        let mut data = mutex.lock().unwrap();
                        data.connected = true;
                        tx.send(Event::Connected).unwrap();
                    }
                    ComEvent::Disconnected => {
                        info!("Disconnected!");
                        let mut data = mutex.lock().unwrap();
                        data.connected = false;
                        tx.send(Event::Disconnected).unwrap();
                        if data.filesync {
                            filesync.take();
                            tx.send(Event::Error(Error::Disconnected)).unwrap();
                            tx.send(Event::FileSync(FileSync::Aborted)).unwrap();
                            data.filesync = false;
                        }
                        if data.tagsync.is_some() {
                            tagsync.take();
                            tx.send(Event::Error(Error::Disconnected)).unwrap();
                            tx.send(Event::TagSync(TagSync::Aborted)).unwrap();
                            data.tagsync.take();
                        }
                    }
                    ComEvent::Message(msg) => {
                        debug!("Message: {msg}");
                        match json.parse(&msg) {
                            Ok(m) => {
                                Self::handle_message(
                                    m,
                                    &com,
                                    &json,
                                    &tx,
                                    shared.clone(),
                                    filesync.as_mut(),
                                    tagsync.as_mut(),
                                );
                            }
                            Err(e) => tx.send(Event::Error(e.into())).unwrap(),
                        }
                    }
                }
            }

            let mut data = mutex.lock().unwrap();
            if data.filesync {
                let fs = filesync.get_or_insert_with(SyncFiles::start);
                match fs.state() {
                    FileSyncState::Finished => {
                        let mut f = fileview.lock().unwrap();
                        f.rebuild(filesync.take().unwrap());
                        let filelist = f.get_all_tracks_in_tree(f.prefix());
                        let mut t = tagview.lock().unwrap();
                        t.remove_tracks_except(filelist);
                        tx.send(Event::FileSync(FileSync::Completed)).unwrap();
                        data.filesync = false;
                    }
                    FileSyncState::Timeout => {
                        filesync.take();
                        tx.send(Event::Error(Error::Timeout)).unwrap();
                        tx.send(Event::FileSync(FileSync::Aborted)).unwrap();
                        data.filesync = false;
                    }
                    FileSyncState::Error(e) => {
                        filesync.take();
                        tx.send(Event::Error(e.into())).unwrap();
                        tx.send(Event::FileSync(FileSync::Aborted)).unwrap();
                        data.filesync = false;
                    }
                    FileSyncState::NextToSync(list) => {
                        if list.is_empty() {
                            com.send(json.get_file_list(None));
                        } else {
                            for path in list {
                                com.send(json.get_file_list(Some(path)));
                            }
                        }
                    }
                    FileSyncState::Waiting => (),
                }
            }
            if let Some(dir) = &data.tagsync {
                let ts = tagsync.get_or_insert_with(|| {
                    let f = fileview.lock().unwrap();
                    SyncTags::start(dir, f)
                });
                match ts.state() {
                    TagSyncState::Finished => {
                        let mut t = tagview.lock().unwrap();
                        t.rebuild(tagsync.take().unwrap());
                        tx.send(Event::TagSync(TagSync::Completed)).unwrap();
                        data.tagsync.take();
                    }
                    TagSyncState::Timeout => {
                        tagsync.take();
                        tx.send(Event::Error(Error::Timeout)).unwrap();
                        tx.send(Event::TagSync(TagSync::Aborted)).unwrap();
                        data.tagsync.take();
                    }
                    TagSyncState::Error(e) => {
                        tagsync.take();
                        tx.send(Event::Error(e.into())).unwrap();
                        tx.send(Event::TagSync(TagSync::Aborted)).unwrap();
                        data.tagsync.take();
                    }
                    TagSyncState::NextToSync(list, n_synced, n_total) => {
                        tx.send(Event::TagSync(TagSync::Step(n_synced, n_total)))
                            .unwrap();
                        for file in list {
                            com.send(json.get_track_info(file));
                        }
                    }
                    TagSyncState::Waiting => (),
                }
            }
        }
        debug!("quit");
    }

    fn handle_message(
        msg: Message,
        _com: &Com,
        _json: &Handler,
        tx: &Sender<Event>,
        shared: Arc<(Mutex<SharedData>, Condvar)>,
        fs: Option<&mut SyncFiles>,
        ts: Option<&mut SyncTags>,
    ) {
        match msg {
            Message::Response(resp) => match resp {
                Response::InfoConnection(res) => match res {
                    Ok(connection) => {
                        let evt = Event::InfoConnection(Connection {
                            mode: connection.mode,
                        });
                        tx.send(evt).unwrap();
                    }
                    Err(e) => tx.send(Event::Error(e.into())).unwrap(),
                },
                Response::InfoAbout(res) => match res {
                    Ok(about) => {
                        let evt = Event::InfoAbout(About {
                            project: about.project,
                            version: about.version,
                            esp_idf: about.esp_idf,
                        });
                        tx.send(evt).unwrap();
                    }
                    Err(e) => tx.send(Event::Error(e.into())).unwrap(),
                },
                Response::InfoMemory(res) => match res {
                    Ok(info) => {
                        let evt = Event::InfoMemory(Memory {
                            heap: Heap {
                                allocated: info.heap.allocated,
                                free: info.heap.free,
                                minimum_free: info.heap.minimum_free,
                            },
                        });
                        tx.send(evt).unwrap();
                    }
                    Err(e) => tx.send(Event::Error(e.into())).unwrap(),
                },
                Response::InfoSPIFlash(res) => match res {
                    Ok(info) => {
                        let mut files = Vec::new();
                        for f in info.files {
                            files.push(File {
                                name: f.name,
                                content_type: f.content_type,
                                size: f.size,
                                md5: f.md5,
                            });
                        }
                        let evt = Event::InfoSPIFlash(SPIFlash {
                            total: info.total,
                            free: info.free,
                            files,
                        });
                        tx.send(evt).unwrap();
                    }
                    Err(e) => tx.send(Event::Error(e.into())).unwrap(),
                },
                Response::ScanResult(res) => match res {
                    Ok(list) => {
                        let mut networks = Vec::new();
                        for e in list {
                            networks.push(e.into());
                        }
                        let evt = Event::WiFiScanResult(networks);
                        tx.send(evt).unwrap();
                    }
                    Err(e) => tx.send(Event::Error(e.into())).unwrap(),
                },
                Response::NetworkList(res) => match res {
                    Ok(list) => {
                        let mut networks = Vec::new();
                        for e in list {
                            networks.push(e.ssid);
                        }
                        let evt = Event::WiFiNetworkList(networks);
                        tx.send(evt).unwrap();
                    }
                    Err(e) => tx.send(Event::Error(e.into())).unwrap(),
                },
                Response::FileList(resp) => {
                    if let Some(fs) = fs {
                        fs.insert_response(resp);
                    }
                }
                Response::TrackInfo(resp) => {
                    if let Some(ts) = ts {
                        ts.insert_response(resp);
                    }
                }
                Response::SetNetwork(res)
                | Response::DeleteNetwork(res)
                | Response::PlayTrack(res)
                | Response::Stop(res)
                | Response::Pause(res)
                | Response::SetVolume(res) => match res {
                    Ok(_empty) => {
                        let evt = Event::Ok;
                        tx.send(evt).unwrap();
                    }
                    Err(e) => tx.send(Event::Error(e.into())).unwrap(),
                },
            },
            Message::Notification(ntfn) => match ntfn {
                Notification::Volume(vol) => {
                    let evt = Event::Volume(vol.into());
                    tx.send(evt).unwrap();
                }
                Notification::AudioState(state) => {
                    let (mutex, ..) = &*shared;
                    let mut data = mutex.lock().unwrap();
                    let s = state.into();
                    if let AudioState::Play { file, .. } | AudioState::Pause { file, .. } = &s {
                        data.current_track.replace(file.clone());
                    } else {
                        data.current_track.take();
                    }
                    let evt = Event::AudioState(s);
                    tx.send(evt).unwrap();
                }
            },
        }
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.cmd.send(Command::Quit).unwrap();
        self.handle.take().unwrap().join().unwrap();
    }
}

impl From<json::Error> for Error {
    fn from(value: json::Error) -> Self {
        Error::RPC(value.to_string())
    }
}

impl From<jsonrpc::ExecError> for Error {
    fn from(value: jsonrpc::ExecError) -> Self {
        Error::Remote {
            code: value.code,
            message: value.message,
        }
    }
}

impl From<json::ScannedNetwork> for Network {
    fn from(value: json::ScannedNetwork) -> Self {
        Network {
            ssid: value.ssid,
            rssi: value.rssi,
        }
    }
}

impl From<json::Volume> for i32 {
    fn from(value: json::Volume) -> Self {
        _ = value.right;
        value.left
    }
}

impl From<json::AudioState> for AudioState {
    fn from(value: json::AudioState) -> Self {
        if value.mode == "PLAY"
            && let Some(file) = value.file
        {
            AudioState::Play {
                file,
                pos: value.pos,
            }
        } else if value.mode == "PAUSE"
            && let Some(file) = value.file
        {
            AudioState::Pause {
                file,
                pos: value.pos,
            }
        } else {
            AudioState::Stop
        }
    }
}

impl fmt::Display for Element {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.name)
    }
}
