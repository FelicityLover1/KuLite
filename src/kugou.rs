use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use base64::prelude::*;
use serde_json::{json, Value};

use crate::cache::AudioCache;
use crate::crypto::*;
use crate::http::{send_request, url_encode};
use crate::models::*;
use crate::store::{beijing_date_string, beijing_timestamp, unix_millis, unix_secs, DataStore};

const DEFAULT_UA: &str = "Android15-1070-11440-46-0-DiscoveryDRADProtocol-wifi";
const LOGIN_UA: &str = "Android16-1070-11440-130-0-LOGIN-wifi";
const VIP_CLAIM_UA: &str = "Android15-1070-11440-46-0-ReportPlaySongToServerProtocol-wifi";

#[derive(Clone, Debug)]
pub struct SongUrlResult {
    pub ok: bool,
    pub urls: Vec<String>,
    pub ext: String,
    pub is_trial: bool,
    pub notice: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct QrCreateResult {
    pub ok: bool,
    pub key: String,
    pub image_bytes: Option<Vec<u8>>,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct QrCheckResult {
    pub ok: bool,
    pub status: i64, // Kugou: 0=expired, 1=wait, 2=scanned, 4=ok; WX: 408=wait, 404=scanned, 405=ok
    pub nickname: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct RadioPullResult {
    pub ok: bool,
    pub tracks: Vec<TrackInfo>,
    pub mark_list: String,
    pub error: Option<String>,
}

pub struct KugouClient {
    store: Arc<DataStore>,
    verify_auth: Mutex<(String, u64)>,
    wx_ticket: Mutex<Option<(String, u64)>>,
}

impl KugouClient {
    pub fn new(store: Arc<DataStore>) -> Self {
        Self {
            store,
            verify_auth: Mutex::new((String::new(), 0)),
            wx_ticket: Mutex::new(None),
        }
    }

    pub fn clear_runtime_cache(&self) {
        if let Ok(mut g) = self.verify_auth.lock() {
            g.0.clear();
            g.1 = 0;
        }
    }

    fn val_str<'a>(v: &'a Value, keys: &[&str]) -> &'a str {
        let Some(obj) = v.as_object() else { return "" };
        for k in keys {
            if let Some(s) = obj.get(*k).and_then(|x| x.as_str()) {
                if !s.trim().is_empty() {
                    return s.trim();
                }
            }
        }
        ""
    }

    fn val_i64(v: &Value, keys: &[&str]) -> i64 {
        let Some(obj) = v.as_object() else { return 0 };
        for k in keys {
            if let Some(x) = obj.get(*k) {
                if let Some(n) = x.as_i64() {
                    return n;
                }
                if let Some(u) = x.as_u64() {
                    return u as i64;
                }
                if let Some(s) = x.as_str() {
                    if let Ok(n) = s.trim().parse::<i64>() {
                        return n;
                    }
                }
            }
        }
        0
    }

    fn normalize_cover(raw: &str, size: u32) -> String {
        let s = raw.trim();
        if s.is_empty() {
            return String::new();
        }
        let s = s.replace("{size}", &size.to_string()).replace("{SIZE}", &size.to_string());
        if let Some(rest) = s.strip_prefix("http://") {
            format!("https://{rest}")
        } else {
            s
        }
    }

    pub fn normalize_track(item: &Value) -> Option<TrackInfo> {
        let base = item.get("song").filter(|x| x.is_object()).unwrap_or(item);
        let audio_info = base.get("audio_info").or_else(|| item.get("audio_info"));
        let album_info = base.get("album_info").or_else(|| item.get("album_info"));
        let trans_param = base.get("trans_param").or_else(|| item.get("trans_param"));

        let mut hash = Self::val_str(base, &["hash", "FileHash", "Hash"]).to_string();
        if hash.is_empty() {
            if let Some(ai) = audio_info {
                hash = Self::val_str(ai, &["hash", "hash_128"]).to_string();
            }
        }
        if hash.is_empty() {
            hash = Self::val_str(item, &["hash"]).to_string();
        }
        hash = hash.trim().to_ascii_uppercase();
        if hash.is_empty() {
            return None;
        }

        let mut raw_title = Self::val_str(
            base,
            &[
                "songname",
                "SongName",
                "ori_audio_name",
                "audio_name",
                "filename",
                "name",
            ],
        )
        .to_string();
        if raw_title.is_empty() {
            raw_title = Self::val_str(item, &["songname", "ori_audio_name", "name"]).to_string();
        }

        let mut raw_artist =
            Self::val_str(base, &["singername", "SingerName", "author_name"]).to_string();
        if raw_artist.is_empty() {
            raw_artist = Self::val_str(item, &["author_name", "singername"]).to_string();
        }
        if raw_artist.is_empty() {
            if let Some(arr) = base.get("singerinfo").and_then(|x| x.as_array()) {
                let parts: Vec<&str> = arr
                    .iter()
                    .map(|x| Self::val_str(x, &["name", "author_name"]))
                    .filter(|s| !s.is_empty())
                    .collect();
                raw_artist = parts.join("、");
            }
        }
        if raw_artist.is_empty() {
            if let Some(arr) = item.get("authors").and_then(|x| x.as_array()) {
                let parts: Vec<&str> = arr
                    .iter()
                    .map(|x| Self::val_str(x, &["author_name", "name"]))
                    .filter(|s| !s.is_empty())
                    .collect();
                raw_artist = parts.join("、");
            }
        }

        let (name, artist) = AudioCache::clean_title(&raw_title, &raw_artist);

        let mut album = Self::val_str(base, &["album_name", "AlbumName", "remark"]).to_string();
        if album.is_empty() {
            if let Some(ai) = album_info {
                album = Self::val_str(ai, &["album_name"]).to_string();
            }
        }
        if album.is_empty() {
            album = Self::val_str(item, &["album_name"]).to_string();
        }

        let album_id_num = Self::val_i64(base, &["album_id", "AlbumID"]);
        let album_id = if album_id_num > 0 {
            album_id_num.to_string()
        } else {
            let s = Self::val_str(base, &["album_id", "AlbumID"]);
            if !s.is_empty() {
                s.to_string()
            } else if let Some(ai) = album_info {
                let n = Self::val_i64(ai, &["album_id"]);
                if n > 0 { n.to_string() } else { "0".to_string() }
            } else {
                "0".to_string()
            }
        };

        let mut album_audio_id = Self::val_i64(base, &["album_audio_id", "MixSongID", "mixsongid"]);
        if album_audio_id == 0 {
            album_audio_id = Self::val_i64(item, &["mixsongid", "album_audio_id"]);
        }
        let mut fileid = Self::val_i64(base, &["fileid"]);
        if fileid == 0 {
            fileid = Self::val_i64(item, &["fileid"]);
        }

        let mut dur = Self::val_i64(base, &["timelen", "Duration", "duration"]);
        if dur == 0 {
            if let Some(ai) = audio_info {
                dur = Self::val_i64(ai, &["timelength", "duration"]);
            }
        }
        if dur == 0 {
            dur = Self::val_i64(item, &["timelen", "duration"]);
        }
        if dur > 36000 {
            dur = (dur + 500) / 1000;
        }

        let mut raw_cover = trans_param
            .map(|tp| Self::val_str(tp, &["union_cover"]))
            .unwrap_or("")
            .to_string();
        if raw_cover.is_empty() {
            if let Some(ai) = album_info {
                raw_cover = Self::val_str(ai, &["sizable_cover"]).to_string();
            }
        }
        if raw_cover.is_empty() {
            raw_cover =
                Self::val_str(base, &["sizable_cover", "cover", "album_img", "Image"]).to_string();
        }
        if raw_cover.is_empty() {
            raw_cover = Self::val_str(item, &["sizable_cover", "union_cover"]).to_string();
        }

        let mut size128 = Self::val_i64(base, &["filesize", "FileSize"]).max(0) as u64;
        if size128 == 0 {
            if let Some(ai) = audio_info {
                size128 = Self::val_i64(ai, &["filesize", "filesize_128"]).max(0) as u64;
            }
        }
        let mut privilege = Self::val_i64(base, &["privilege"]);
        if privilege == 0 {
            privilege = Self::val_i64(item, &["privilege"]);
        }
        let mut add_time = Self::val_i64(base, &["addtime", "add_time", "create_time", "publish_time"]).max(0) as u64;
        if add_time == 0 {
            add_time = Self::val_i64(item, &["addtime", "add_time", "create_time", "publish_time"]).max(0) as u64;
        }

        Some(TrackInfo {
            hash,
            name,
            artist,
            album,
            album_id,
            album_audio_id,
            mixsongid: album_audio_id,
            fileid,
            duration: dur.clamp(0, 86400) as u32,
            cover: Self::normalize_cover(&raw_cover, 240),
            size128,
            privilege,
            add_time,
        })
    }

    fn request_raw(
        &self,
        method: &str,
        base_url: &str,
        path: &str,
        extra_params: &[(&str, String)],
        body: Option<(&str, &str)>, // (text, content_type)
        extra_headers: &[(&str, &str)],
        web_sign: bool,
        not_sign: bool,
        clear_defaults: bool,
        encrypt_key: bool,
        dfid_override: Option<&str>,
    ) -> Result<Vec<u8>, String> {
        let snap = self.store.state_snapshot();
        let dev = snap.device;
        let auth = snap.auth;

        let dfid = dfid_override
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                if dev.mobile_dfid.is_empty() {
                    "-".to_string()
                } else {
                    dev.mobile_dfid.clone()
                }
            });
        let mid = dev.mid;
        let uuid = md5_hex(dev.guid.as_bytes());
        let clienttime = unix_secs().to_string();

        let mut params = BTreeMap::<String, String>::new();
        if !clear_defaults {
            params.insert("dfid".into(), dfid.clone());
            params.insert("mid".into(), mid.clone());
            params.insert("uuid".into(), uuid);
            params.insert("appid".into(), LITE_APPID.into());
            params.insert("clientver".into(), LITE_CLIENTVER.into());
            params.insert("clienttime".into(), clienttime.clone());
            if !auth.token.is_empty() {
                params.insert("token".into(), auth.token.clone());
            }
            if auth.userid > 0 {
                params.insert("userid".into(), auth.userid.to_string());
            }
        }
        for (k, v) in extra_params {
            params.insert((*k).to_string(), v.clone());
        }

        if encrypt_key {
            let h = params.get("hash").cloned().unwrap_or_default();
            let appid = params
                .get("appid")
                .cloned()
                .unwrap_or_else(|| LITE_APPID.to_string());
            let uid = params
                .get("userid")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            params.insert("key".into(), sign_key(&h, &mid, uid, &appid));
        }

        let body_str = body.map(|(b, _)| b).unwrap_or("");
        if !not_sign && !params.contains_key("signature") {
            let sig = if web_sign {
                signature_web_params(&params, body_str)
            } else {
                signature_android_params(&params, body_str)
            };
            params.insert("signature".into(), sig);
        }

        let qs: String = params
            .iter()
            .map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v)))
            .collect::<Vec<_>>()
            .join("&");
        let full_url = if qs.is_empty() {
            format!("{}{path}", base_url.trim_end_matches('/'))
        } else {
            format!("{}{path}?{qs}", base_url.trim_end_matches('/'))
        };

        let cookie_hdr = format!(
            "dfid={dfid}; KUGOU_API_MID={mid}; kg_mid={mid}; kg_dfid={dfid}; token={}; userid={}",
            auth.token, auth.userid
        );
        let mut headers: Vec<(String, String)> = vec![
            ("User-Agent".into(), DEFAULT_UA.into()),
            ("dfid".into(), dfid),
            ("mid".into(), mid),
            (
                "clienttime".into(),
                params
                    .get("clienttime")
                    .cloned()
                    .unwrap_or(clienttime),
            ),
            ("kg-rc".into(), "1".into()),
            ("kg-thash".into(), "5d816a0".into()),
            ("kg-rec".into(), "1".into()),
            ("kg-rf".into(), "B9EDA08A64250DEFFBCADDEE00F8F25F".into()),
            ("Cookie".into(), cookie_hdr),
        ];
        if let Some((_, ct)) = body {
            headers.push(("Content-Type".into(), ct.to_string()));
        }
        for (hk, hv) in extra_headers {
            headers.retain(|(k, _)| !k.eq_ignore_ascii_case(hk));
            headers.push(((*hk).to_string(), (*hv).to_string()));
        }

        let resp = send_request(
            method,
            &full_url,
            &headers,
            body.map(|(b, _)| b.as_bytes()),
            15000,
        )?;
        if resp.status >= 500 {
            return Err(format!("网关异常 HTTP {}", resp.status));
        }
        Ok(resp.body)
    }

    fn request_json(
        &self,
        method: &str,
        base_url: &str,
        path: &str,
        extra_params: &[(&str, String)],
        body: Option<(&str, &str)>,
        extra_headers: &[(&str, &str)],
        web_sign: bool,
        not_sign: bool,
        clear_defaults: bool,
        encrypt_key: bool,
        dfid_override: Option<&str>,
    ) -> Result<Value, String> {
        let bytes = self.request_raw(
            method,
            base_url,
            path,
            extra_params,
            body,
            extra_headers,
            web_sign,
            not_sign,
            clear_defaults,
            encrypt_key,
            dfid_override,
        )?;
        let txt = String::from_utf8_lossy(&bytes);
        let trimmed = txt.trim().trim_start_matches('\u{feff}');
        serde_json::from_str::<Value>(trimmed).map_err(|e| format!("JSON解析失败: {e}"))
    }

    // ===== 设备注册（严格隔离移动端 mobileDfid 与匿名 webDfid） =====
    pub fn register_dev(&self, force: bool, allow_web_fallback: bool) -> Result<String, String> {
        let snap = self.store.state_snapshot();
        if !force && !snap.device.mobile_dfid.is_empty() && snap.device.mobile_dfid != "-" {
            return Ok(snap.device.mobile_dfid);
        }

        let dev = snap.device;
        let auth = snap.auth;
        let uuid = md5_hex(dev.guid.as_bytes());
        let dev_json = json!({
            "availableRamSize": 4983533568u64,
            "availableRomSize": 48114719u64,
            "availableSDSize": 48114717u64,
            "basebandVer": "",
            "batteryLevel": 100,
            "batteryStatus": 3,
            "brand": "Redmi",
            "buildSerial": "unknown",
            "device": "marble",
            "imei": dev.guid,
            "imsi": "",
            "manufacturer": "Xiaomi",
            "uuid": uuid,
            "accelerometer": false, "accelerometerValue": "",
            "gravity": false, "gravityValue": "",
            "gyroscope": false, "gyroscopeValue": "",
            "light": false, "lightValue": "",
            "magnetic": false, "magneticValue": "",
            "orientation": false, "orientationValue": "",
            "pressure": false, "pressureValue": "",
            "step_counter": false, "step_counterValue": "",
            "temperature": false, "temperatureValue": ""
        })
        .to_string();

        for ep in ["/risk/v3/r_register_dev", "/risk/v2/r_register_dev"] {
            if let Ok((aes_b64, aes_key6)) = playlist_aes_encrypt(&dev_json) {
                let p_plain = json!({ "aes": aes_key6, "uid": auth.userid, "token": auth.token }).to_string();
                if let Ok(p_hex) = rsa_encrypt_pkcs1_v15_lite(&p_plain) {
                    if let Ok(raw) = self.request_raw(
                        "POST",
                        "https://userservice.kugou.com",
                        ep,
                        &[
                            ("part", "1".into()),
                            ("platid", "1".into()),
                            ("p", p_hex),
                        ],
                        Some((&aes_b64, "application/json;charset=utf-8")),
                        &[],
                        false,
                        false,
                        false,
                        false,
                        Some("-"),
                    ) {
                        let dec_str = playlist_aes_decrypt_bytes(&raw, &aes_key6)
                            .unwrap_or_else(|_| String::from_utf8_lossy(&raw).to_string());
                        if let Ok(v) = serde_json::from_str::<Value>(&dec_str) {
                            let dfid = v
                                .get("data")
                                .and_then(|d| d.get("dfid"))
                                .and_then(|x| x.as_str())
                                .unwrap_or("");
                            if Self::val_i64(&v, &["status"]) == 1 && !dfid.is_empty() {
                                self.store.set_dfid(dfid, true);
                                self.store
                                    .log("INFO", "device", &format!("移动端 dfid 注册成功 ({ep}): {dfid}"));
                                return Ok(dfid.to_string());
                            }
                        }
                    }
                }
            }
        }

        if !allow_web_fallback {
            return Err("移动端 dfid 暂未返回".into());
        }
        if !force && !dev.web_dfid.is_empty() && dev.web_dfid != "-" {
            return Ok(dev.web_dfid);
        }

        // 匿名隔离 webDfid（仅兜底播链，绝不携带用户 userid/token）
        let anon_guid = generate_guid();
        let anon_mid = calculate_mid(&anon_guid);
        let b64 = BASE64_STANDARD.encode(
            json!({ "mid": anon_mid, "uuid": anon_guid, "appid": "1014", "userid": "0" })
                .to_string()
                .as_bytes(),
        );
        let mut vals = vec![
            anon_mid.as_str(),
            anon_guid.as_str(),
            "1014",
            "0",
            "4",
            "",
        ];
        vals.sort();
        let sig = md5_hex(format!("1014{}1014", vals.concat()).as_bytes());
        let url = format!(
            "https://userservice.kugou.com/risk/v1/r_register_dev?mid={}&uuid={}&appid=1014&userid=0&platid=4&p.token=&signature={sig}",
            url_encode(&anon_mid),
            url_encode(&anon_guid)
        );
        let resp = send_request("POST", &url, &[], Some(b64.as_bytes()), 10000)?;
        let v: Value = serde_json::from_slice(&resp.body).map_err(|e| e.to_string())?;
        let dfid = v
            .get("data")
            .and_then(|d| d.get("dfid"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        if Self::val_i64(&v, &["status"]) == 1 && !dfid.is_empty() {
            self.store.set_dfid(dfid, false);
            self.store
                .log("INFO", "device", &format!("已获取播链专用匿名 webDfid: {dfid}"));
            return Ok(dfid.to_string());
        }
        Err("注册 dfid 失败".into())
    }

    // ===== 酷狗概念版二维码登录 =====
    pub fn get_qr_code(&self) -> QrCreateResult {
        let res = self.request_json(
            "GET",
            "https://login-user.kugou.com",
            "/v2/qrcode",
            &[
                ("appid", "1001".into()),
                ("type", "1".into()),
                ("plat", "4".into()),
                (
                    "qrcode_txt",
                    format!("https://h5.kugou.com/apps/loginQRCode/html/index.html?appid={LITE_APPID}&"),
                ),
                ("srcappid", SRC_APPID.into()),
            ],
            None,
            &[],
            true,
            false,
            false,
            false,
            None,
        );
        match res {
            Ok(v) if Self::val_i64(&v, &["status"]) == 1 => {
                let data = &v["data"];
                let key = Self::val_str(data, &["qrcode"]).to_string();
                let img_str = Self::val_str(data, &["qrcode_img"]);
                let b64 = img_str
                    .find("base64,")
                    .map(|i| &img_str[i + 7..])
                    .unwrap_or(img_str);
                let img_bytes = BASE64_STANDARD.decode(b64.trim()).ok();
                QrCreateResult {
                    ok: !key.is_empty(),
                    key,
                    image_bytes: img_bytes,
                    error: None,
                }
            }
            Ok(v) => QrCreateResult {
                ok: false,
                key: String::new(),
                image_bytes: None,
                error: Some(Self::val_str(&v, &["error_msg"]).to_string()),
            },
            Err(e) => QrCreateResult {
                ok: false,
                key: String::new(),
                image_bytes: None,
                error: Some(e),
            },
        }
    }

    pub fn check_qr_code(&self, qrcode: &str) -> QrCheckResult {
        let dev = self.store.state_snapshot().device.dev;
        let res = self.request_json(
            "GET",
            "https://login-user.kugou.com",
            "/v2/get_userinfo_qrcode",
            &[
                ("plat", "4".into()),
                ("appid", LITE_APPID.into()),
                ("srcappid", SRC_APPID.into()),
                ("qrcode", qrcode.to_string()),
                ("dev", dev),
            ],
            None,
            &[],
            true,
            false,
            false,
            false,
            None,
        );
        match res {
            Ok(v) => {
                let data = &v["data"];
                let st = Self::val_i64(data, &["status"]);
                let nick = Self::val_str(data, &["nickname"]).to_string();
                if st == 4 {
                    let token = Self::val_str(data, &["token"]).to_string();
                    let uid = Self::val_i64(data, &["userid"]).max(0) as u64;
                    let pic = Self::normalize_cover(Self::val_str(data, &["pic"]), 150);
                    if !token.is_empty() && uid > 0 {
                        let now = unix_millis();
                        self.store.update_state(|s| {
                            s.auth.userid = uid;
                            s.auth.token = token;
                            s.auth.nickname = nick.clone();
                            s.auth.pic = pic;
                            s.auth.logged_in_at = now;
                            s.auth.token_refreshed_at = now;
                            s.auth.session_expired = false;
                        });
                        self.clear_runtime_cache();
                        self.store
                            .log("INFO", "auth", &format!("扫码登录成功: uid={uid}, nick={nick}"));
                        let _ = self.register_dev(false, false);
                        let _ = self.get_user_detail();
                        let _ = self.get_vip_detail();
                    }
                }
                QrCheckResult {
                    ok: Self::val_i64(&v, &["status"]) == 1,
                    status: st,
                    nickname: nick,
                    error: None,
                }
            }
            Err(e) => QrCheckResult {
                ok: false,
                status: -1,
                nickname: String::new(),
                error: Some(e),
            },
        }
    }

    // ===== 微信开放平台扫码登录（参考 KuYin-main） =====
    fn fetch_wx_ticket(&self, force: bool) -> Result<String, String> {
        let now = unix_secs();
        if !force {
            if let Ok(g) = self.wx_ticket.lock() {
                if let Some((ref t, ts)) = *g {
                    if now.saturating_sub(ts) < 7000 {
                        return Ok(t.clone());
                    }
                }
            }
        }
        let u1 = format!(
            "https://api.weixin.qq.com/cgi-bin/token?appid={WX_LITE_APPID}&secret={WX_LITE_SECRET}&grant_type=client_credential"
        );
        let r1 = send_request("GET", &u1, &[], None, 10000)?;
        let j1: Value = serde_json::from_slice(&r1.body).map_err(|e| e.to_string())?;
        let access_token = Self::val_str(&j1, &["access_token"]);
        if access_token.is_empty() {
            return Err("获取微信 access_token 失败".into());
        }
        let u2 = format!(
            "https://api.weixin.qq.com/cgi-bin/ticket/getticket?access_token={}&type=2",
            url_encode(access_token)
        );
        let r2 = send_request("GET", &u2, &[], None, 10000)?;
        let j2: Value = serde_json::from_slice(&r2.body).map_err(|e| e.to_string())?;
        let ticket = Self::val_str(&j2, &["ticket"]).to_string();
        if ticket.is_empty() {
            return Err("获取微信 ticket 失败".into());
        }
        if let Ok(mut g) = self.wx_ticket.lock() {
            *g = Some((ticket.clone(), now));
        }
        Ok(ticket)
    }

    pub fn create_wx_qr(&self) -> QrCreateResult {
        let ticket = match self.fetch_wx_ticket(false) {
            Ok(t) => t,
            Err(e) => {
                return QrCreateResult {
                    ok: false,
                    key: String::new(),
                    image_bytes: None,
                    error: Some(e),
                };
            }
        };
        let ts = unix_millis().to_string();
        let noncestr = md5_hex(random_alnum(16, true).as_bytes());
        let sig = sha1_hex(
            format!("appid={WX_LITE_APPID}&noncestr={noncestr}&sdk_ticket={ticket}&timestamp={ts}")
                .as_bytes(),
        );
        let url = format!(
            "https://open.weixin.qq.com/connect/sdk/qrconnect?appid={WX_LITE_APPID}&noncestr={noncestr}&timestamp={ts}&scope=snsapi_userinfo&signature={sig}"
        );
        match send_request("GET", &url, &[], None, 10000) {
            Ok(resp) => match serde_json::from_slice::<Value>(&resp.body) {
                Ok(v) if Self::val_i64(&v, &["errcode"]) == 0 => {
                    let uuid = Self::val_str(&v, &["uuid"]).to_string();
                    let b64 = v
                        .get("qrcode")
                        .and_then(|q| q.get("qrcodebase64"))
                        .and_then(|x| x.as_str())
                        .unwrap_or("");
                    let img = BASE64_STANDARD.decode(b64.trim()).ok();
                    QrCreateResult {
                        ok: !uuid.is_empty() && img.is_some(),
                        key: uuid,
                        image_bytes: img,
                        error: None,
                    }
                }
                _ => QrCreateResult {
                    ok: false,
                    key: String::new(),
                    image_bytes: None,
                    error: Some("微信二维码生成失败，请改用手机验证码或酷狗扫码".into()),
                },
            },
            Err(e) => QrCreateResult {
                ok: false,
                key: String::new(),
                image_bytes: None,
                error: Some(e),
            },
        }
    }

    pub fn check_wx_qr(&self, uuid: &str) -> QrCheckResult {
        let url = format!(
            "https://long.open.weixin.qq.com/connect/l/qrconnect?f=json&uuid={}&_={}",
            url_encode(uuid),
            unix_millis()
        );
        match send_request("GET", &url, &[], None, 12000) {
            Ok(resp) => {
                if let Ok(v) = serde_json::from_slice::<Value>(&resp.body) {
                    let code = Self::val_i64(&v, &["wx_errcode"]);
                    let wx_code = Self::val_str(&v, &["wx_code"]).to_string();
                    if code == 405 && !wx_code.is_empty() {
                        match self.login_by_wx_code(&wx_code) {
                            Ok(nick) => {
                                return QrCheckResult {
                                    ok: true,
                                    status: 405,
                                    nickname: nick,
                                    error: None,
                                }
                            }
                            Err(e) => {
                                return QrCheckResult {
                                    ok: false,
                                    status: -1,
                                    nickname: String::new(),
                                    error: Some(e),
                                }
                            }
                        }
                    }
                    QrCheckResult {
                        ok: true,
                        status: code,
                        nickname: String::new(),
                        error: None,
                    }
                } else {
                    QrCheckResult {
                        ok: true,
                        status: 408,
                        nickname: String::new(),
                        error: None,
                    }
                }
            }
            Err(_) => QrCheckResult {
                ok: true,
                status: 408,
                nickname: String::new(),
                error: None,
            },
        }
    }

    fn login_by_wx_code(&self, code: &str) -> Result<String, String> {
        let u = format!(
            "https://api.weixin.qq.com/sns/oauth2/access_token?secret={WX_LITE_SECRET}&appid={WX_LITE_APPID}&code={}&grant_type=authorization_code",
            url_encode(code)
        );
        let r = send_request("POST", &u, &[], None, 10000)?;
        let oauth: Value = serde_json::from_slice(&r.body).map_err(|e| e.to_string())?;
        let wx_at = Self::val_str(&oauth, &["access_token"]);
        let wx_openid = Self::val_str(&oauth, &["openid"]);
        if wx_at.is_empty() || wx_openid.is_empty() {
            return Err("微信授权换取失败".into());
        }
        let snap = self.store.state_snapshot();
        let now_ms = unix_millis();
        let (enc_params, temp_key) =
            crypto_aes_encrypt_auto(&json!({ "access_token": wx_at }).to_string())?;
        let pk = crypto_rsa_encrypt_lite(
            &json!({ "clienttime_ms": now_ms, "key": temp_key }).to_string(),
        )?
        .to_ascii_uppercase();
        let t1 = aes256_cbc_encrypt_hex(format!("|{now_ms}").as_bytes(), LITE_T1_KEY, LITE_T1_IV)?;
        let t2 = aes256_cbc_encrypt_hex(
            format!(
                "{}|0f607264fc6318a92b9e13c65db7cd3c|{}|{}|{now_ms}",
                snap.device.guid, snap.device.mac, snap.device.dev
            )
            .as_bytes(),
            LITE_T2_KEY,
            LITE_T2_IV,
        )?;
        let body = json!({
            "dev": snap.device.dev,
            "force_login": 1,
            "partnerid": 36,
            "clienttime_ms": now_ms,
            "t1": t1, "t2": t2, "t3": "MCwwLDAsMCwwLDAsMCwwLDA=",
            "openid": wx_openid, "params": enc_params, "pk": pk
        })
        .to_string();
        let mut res = self.request_json(
            "POST",
            "https://gateway.kugou.com",
            "/v6/login_by_openplat",
            &[],
            Some((&body, "application/json;charset=utf-8")),
            &[("x-router", "login.user.kugou.com")],
            false,
            false,
            false,
            false,
            None,
        )?;
        Self::merge_secu_params(&mut res, &temp_key);
        self.apply_login_response(&res, "微信扫码")
    }

    // ===== 手机号短信验证码登录（推荐，带 t1 长期稳定） =====
    pub fn send_sms_code(&self, mobile: &str) -> Result<String, String> {
        let clean = mobile.trim();
        if clean.len() < 6 || !clean.bytes().all(|b| b.is_ascii_digit()) {
            return Err("请输入有效的手机号".into());
        }
        let _ = self.register_dev(false, false);

        // 优先新版加密 /v8/send_mobile_code
        let now_ms = unix_millis();
        let (enc, temp_key) = crypto_aes_encrypt_auto(&json!({ "mobile": clean }).to_string())?;
        let pk = crypto_rsa_encrypt_lite(
            &json!({ "clienttime_ms": now_ms, "key": temp_key }).to_string(),
        )?
        .to_ascii_uppercase();
        let masked = Self::mask_mobile(clean);
        let b8 = json!({
            "plat": "1",
            "businessid": 5,
            "clienttime_ms": now_ms,
            "pk": pk,
            "mobile": masked,
            "params": enc
        })
        .to_string();
        if let Ok(j8) = self.request_json(
            "POST",
            "http://login.user.kugou.com",
            "/v8/send_mobile_code",
            &[],
            Some((&b8, "application/json;charset=utf-8")),
            &[("User-Agent", LOGIN_UA)],
            false,
            false,
            false,
            false,
            None,
        ) {
            if Self::val_i64(&j8, &["status"]) == 1 {
                return Ok("验证码已发送，请查收短信".into());
            }
        }

        // 回退 /v7/send_mobile_code
        let b7 = json!({ "businessid": 5, "mobile": clean, "plat": 3 }).to_string();
        let j7 = self.request_json(
            "POST",
            "https://gateway.kugou.com",
            "/v7/send_mobile_code",
            &[],
            Some((&b7, "application/json;charset=utf-8")),
            &[("x-router", "login.user.kugou.com"), ("User-Agent", LOGIN_UA)],
            false,
            false,
            false,
            false,
            None,
        )?;
        if Self::val_i64(&j7, &["status"]) == 1 {
            return Ok("验证码已发送，请查收短信".into());
        }
        let msg = Self::val_str(&j7, &["error_msg"]);
        Err(if msg.is_empty() {
            format!("发送失败 (code={})", Self::val_i64(&j7, &["error_code"]))
        } else {
            msg.to_string()
        })
    }

    pub fn login_by_sms(&self, mobile: &str, code: &str) -> Result<String, String> {
        let clean = mobile.trim();
        let sms = code.trim();
        if clean.is_empty() || sms.is_empty() {
            return Err("请输入手机号和验证码".into());
        }
        let _ = self.register_dev(false, false);
        let snap = self.store.state_snapshot();
        let dev = snap.device;
        let now_ms = unix_millis();
        let (enc, temp_key) =
            crypto_aes_encrypt_auto(&json!({ "mobile": clean, "code": sms }).to_string())?;
        let pk = crypto_rsa_encrypt_lite(
            &json!({ "clienttime_ms": now_ms, "key": temp_key }).to_string(),
        )?
        .to_ascii_uppercase();
        let t1 = aes256_cbc_encrypt_hex(format!("|{now_ms}").as_bytes(), LITE_T1_KEY, LITE_T1_IV)?;
        let t2 = aes256_cbc_encrypt_hex(
            format!(
                "{}|0f607264fc6318a92b9e13c65db7cd3c|{}|{}|{now_ms}",
                dev.guid, dev.mac, dev.dev
            )
            .as_bytes(),
            LITE_T2_KEY,
            LITE_T2_IV,
        )?;
        let dfid = if dev.mobile_dfid.is_empty() {
            "-".to_string()
        } else {
            dev.mobile_dfid.clone()
        };
        let body = json!({
            "plat": 1,
            "support_multi": 1,
            "t1": t1,
            "t2": t2,
            "clienttime_ms": now_ms,
            "mobile": Self::mask_mobile(clean),
            "key": sign_params_key(&now_ms.to_string()),
            "pk": pk,
            "params": enc,
            "dfid": dfid,
            "dev": dev.dev,
            "gitversion": "5f0b7c4"
        })
        .to_string();

        let mut res = self.request_json(
            "POST",
            "https://loginserviceretry.kugou.com",
            "/v7/login_by_verifycode",
            &[],
            Some((&body, "application/json;charset=utf-8")),
            &[("support-calm", "1"), ("User-Agent", LOGIN_UA)],
            false,
            false,
            false,
            false,
            None,
        )?;
        Self::merge_secu_params(&mut res, &temp_key);
        self.apply_login_response(&res, "短信验证码")
    }

    fn mask_mobile(m: &str) -> String {
        if m.len() == 11 {
            format!("{}*****{}", &m[..3], &m[8..])
        } else if m.len() > 4 {
            format!("{}*****{}", &m[..2], &m[m.len() - 1..])
        } else {
            m.to_string()
        }
    }

    fn merge_secu_params(res: &mut Value, temp_key: &str) {
        let Some(obj) = res.get_mut("data").and_then(|d| d.as_object_mut()) else {
            return;
        };
        let Some(secu) = obj
            .get("secu_params")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
        else {
            return;
        };
        if let Ok(dec) = crypto_aes_decrypt(&secu, temp_key) {
            if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&dec) {
                for (k, v) in map {
                    obj.insert(k, v);
                }
            } else if !dec.is_empty() {
                obj.insert("token".into(), Value::String(dec));
            }
        }
    }

    fn apply_login_response(&self, res: &Value, label: &str) -> Result<String, String> {
        if Self::val_i64(res, &["status"]) != 1 {
            let msg = Self::val_str(res, &["error_msg"]);
            return Err(if msg.is_empty() {
                format!("登录失败 (code={})", Self::val_i64(res, &["error_code"]))
            } else {
                msg.to_string()
            });
        }
        let data = &res["data"];
        let token = Self::val_str(data, &["token"]).to_string();
        let uid = Self::val_i64(data, &["userid"]).max(0) as u64;
        if token.is_empty() || uid == 0 {
            return Err("登录响应缺少 token/userid".into());
        }
        let t1 = Self::val_str(data, &["t1"]).to_string();
        let nick = Self::val_str(data, &["nickname", "username"]).to_string();
        let pic = Self::normalize_cover(Self::val_str(data, &["pic"]), 150);
        let vip_type = Self::val_i64(data, &["vip_type"]);
        let vip_token = Self::val_str(data, &["vip_token"]).to_string();
        let dfid_out = Self::val_str(data, &["dfid"]).to_string();
        if !dfid_out.is_empty() {
            self.store.set_dfid(&dfid_out, true);
        }
        let now = unix_millis();
        self.store.update_state(|s| {
            s.auth.userid = uid;
            s.auth.token = token;
            if !t1.is_empty() {
                s.auth.t1 = t1;
            }
            if !nick.is_empty() {
                s.auth.nickname = nick.clone();
            }
            if !pic.is_empty() {
                s.auth.pic = pic;
            }
            s.auth.vip_type = vip_type;
            s.auth.vip_token = vip_token;
            s.auth.logged_in_at = now;
            s.auth.token_refreshed_at = now;
            s.auth.session_expired = false;
        });
        self.clear_runtime_cache();
        self.store
            .log("INFO", "auth", &format!("{label}登录成功: uid={uid}, nick={nick}"));
        let _ = self.get_user_detail();
        let _ = self.get_vip_detail();
        Ok(nick)
    }

    pub fn refresh_token(&self) -> bool {
        let snap = self.store.state_snapshot();
        if !snap.auth.is_logged_in() || snap.auth.t1.is_empty() {
            return false;
        }
        let now_ms = unix_millis();
        let Ok(p3) = aes256_cbc_encrypt_hex(
            json!({ "clienttime": now_ms / 1000, "token": snap.auth.token })
                .to_string()
                .as_bytes(),
            LITE_TOKEN_KEY,
            LITE_TOKEN_IV,
        ) else {
            return false;
        };
        let Ok((enc_params, temp_key)) = crypto_aes_encrypt_auto("{}") else {
            return false;
        };
        let Ok(pk) = crypto_rsa_encrypt_lite(
            &json!({ "clienttime_ms": now_ms, "key": temp_key }).to_string(),
        ) else {
            return false;
        };
        let Ok(t1) = aes256_cbc_encrypt_hex(
            format!("{}|{now_ms}", snap.auth.t1).as_bytes(),
            LITE_T1_KEY,
            LITE_T1_IV,
        ) else {
            return false;
        };
        let Ok(t2) = aes256_cbc_encrypt_hex(
            format!(
                "{}|0f607264fc6318a92b9e13c65db7cd3c|{}|{}|{now_ms}",
                snap.device.guid, snap.device.mac, snap.device.dev
            )
            .as_bytes(),
            LITE_T2_KEY,
            LITE_T2_IV,
        ) else {
            return false;
        };
        let dfid = if snap.device.mobile_dfid.is_empty() {
            "-".to_string()
        } else {
            snap.device.mobile_dfid.clone()
        };
        let body = json!({
            "dfid": dfid, "p3": p3, "plat": 1, "t1": t1, "t2": t2,
            "t3": "MCwwLDAsMCwwLDAsMCwwLDA=", "pk": pk, "params": enc_params,
            "userid": snap.auth.userid.to_string(), "clienttime_ms": now_ms, "dev": snap.device.dev
        })
        .to_string();
        if let Ok(mut res) = self.request_json(
            "POST",
            "https://gateway.kugou.com",
            "/v5/login_by_token",
            &[],
            Some((&body, "application/json;charset=utf-8")),
            &[("x-router", "login.user.kugou.com")],
            false,
            false,
            false,
            false,
            None,
        ) {
            Self::merge_secu_params(&mut res, &temp_key);
            if Self::val_i64(&res, &["status"]) == 1 {
                let data = &res["data"];
                let tok = Self::val_str(data, &["token"]).to_string();
                let new_t1 = Self::val_str(data, &["t1"]).to_string();
                if !tok.is_empty() {
                    self.store.update_state(|s| {
                        s.auth.token = tok;
                        if !new_t1.is_empty() {
                            s.auth.t1 = new_t1;
                        }
                        s.auth.token_refreshed_at = unix_millis();
                        s.auth.session_expired = false;
                    });
                    self.store.log("INFO", "auth", "Token 自动续期成功");
                    return true;
                }
            }
        }
        false
    }

    pub fn ensure_session_alive(&self) -> bool {
        let snap = self.store.state_snapshot();
        if !snap.auth.is_logged_in() {
            return false;
        }
        match self.get_user_detail() {
            Ok(()) => {
                self.store.update_state(|s| s.auth.session_expired = false);
                let _ = self.get_vip_detail();
                self.store.log(
                    "INFO",
                    "auth",
                    &format!("启动自动登录校验通过: uid={}", snap.auth.userid),
                );
                true
            }
            Err(code) if code == 20018 || code == 20017 => {
                if !snap.auth.t1.is_empty() && self.refresh_token() {
                    let _ = self.get_user_detail();
                    let _ = self.get_vip_detail();
                    return true;
                }
                self.store.update_state(|s| s.auth.session_expired = true);
                self.store.log(
                    "ERROR",
                    "auth",
                    &format!("保存的登录态已失效 (code={code})，需重新登录"),
                );
                false
            }
            Err(_) => true, // 网络暂时抖动保留本地登录态
        }
    }

    // ===== 用户资料与多层 VIP 详情 =====
    pub fn get_user_detail(&self) -> Result<(), i64> {
        let snap = self.store.state_snapshot();
        if !snap.auth.is_logged_in() {
            return Err(0);
        }
        let ts = unix_secs();
        let pk = crypto_rsa_encrypt_lite(
            &json!({ "token": snap.auth.token, "clienttime": ts }).to_string(),
        )
        .map_err(|_| 0i64)?
        .to_ascii_uppercase();
        let body = json!({
            "visit_time": ts,
            "usertype": 1,
            "p": pk,
            "userid": snap.auth.userid
        })
        .to_string();

        let v = self
            .request_json(
                "POST",
                "https://gateway.kugou.com",
                "/v3/get_my_info",
                &[("plat", "1".into())],
                Some((&body, "application/json;charset=utf-8")),
                &[("x-router", "usercenter.kugou.com")],
                false,
                false,
                false,
                false,
                None,
            )
            .map_err(|_| 0i64)?;

        if Self::val_i64(&v, &["status"]) != 1 {
            return Err(Self::val_i64(&v, &["error_code", "errcode"]));
        }
        let d = &v["data"];
        let nick = Self::val_str(d, &["nickname"]).to_string();
        let pic = Self::normalize_cover(Self::val_str(d, &["pic"]), 150);
        let mut dates = Vec::new();
        for (label, keys, pt) in [
            ("超级VIP", &["s_vip_end_time", "ssvip_end_time"][..], "ssvip"),
            ("豪华VIP", &["su_vip_end_time", "vip_end_time"][..], "su_vip"),
            ("音乐包", &["m_end_time"][..], "music_pkg"),
            ("年费VIP", &["y_end_time", "vip_y_endtime"][..], "y_vip"),
        ] {
            let val = Self::val_str(d, keys);
            if Self::is_valid_date(val) {
                dates.push(VipLayerItem {
                    label: label.into(),
                    expire_time: val.into(),
                    product_type: pt.into(),
                });
            }
        }
        self.store.update_state(|s| {
            if !nick.is_empty() {
                s.auth.nickname = nick;
            }
            if !pic.is_empty() {
                s.auth.pic = pic;
            }
            if !dates.is_empty() {
                s.vip.user_info_vip_dates = dates;
            }
        });
        Ok(())
    }

    fn is_valid_date(val: &str) -> bool {
        let s = val.trim();
        s.len() >= 10
            && !s.starts_with("0000")
            && !s.starts_with("1970")
            && s.as_bytes()[4] == b'-'
            && s.as_bytes()[7] == b'-'
    }

    pub fn get_vip_detail(&self) -> Option<VipDetailSummary> {
        let snap = self.store.state_snapshot();
        if !snap.auth.is_logged_in() {
            return None;
        }
        let v = self
            .request_json(
                "GET",
                "https://kugouvip.kugou.com",
                "/v1/get_union_vip",
                &[
                    ("busi_type", "concept".into()),
                    ("opt_product_types", "dvip,qvip,wvip".into()),
                ],
                None,
                &[],
                false,
                false,
                false,
                false,
                None,
            )
            .ok()?;

        if Self::val_i64(&v, &["status"]) != 1 {
            return snap.vip.detail;
        }
        let d = &v["data"];
        let now_bj = beijing_timestamp();
        let is_future = |val: &str| -> bool {
            if !Self::is_valid_date(val) {
                return false;
            }
            let s = val.trim();
            let cmp_len = s.len().min(now_bj.len());
            s >= &now_bj[..cmp_len]
        };

        let mut items: Vec<VipLayerItem> = Vec::new();
        let mut push_item = |label: String, exp: &str, pt: String| {
            if !is_future(exp) {
                return;
            }
            let clean = exp.trim().to_string();
            if !items.iter().any(|x| x.label == label && x.expire_time == clean) {
                items.push(VipLayerItem {
                    label,
                    expire_time: clean,
                    product_type: pt,
                });
            }
        };

        for (label, keys, pt) in [
            ("超级VIP", &["s_vip_end_time", "ssvip_end_time"][..], "ssvip"),
            ("豪华VIP", &["su_vip_end_time", "su_vip_y_endtime"][..], "su_vip"),
            ("酷狗VIP", &["vip_end_time", "vip_endtime"][..], "vip"),
            ("年费VIP", &["y_end_time", "y_endtime", "vip_y_endtime"][..], "y_vip"),
            ("音乐包", &["m_end_time", "m_endtime"][..], "music_pkg"),
        ] {
            push_item(label.into(), Self::val_str(d, keys), pt.into());
        }

        if let Some(arr) = d.get("busi_vip").and_then(|x| x.as_array()) {
            for row in arr {
                let pt = Self::val_str(row, &["product_type"]).to_ascii_lowercase();
                let label = match pt.as_str() {
                    "svip" => "概念版豪华VIP".to_string(),
                    "wvip" => "概念版W会员".to_string(),
                    "tvip" => "概念版畅听VIP".to_string(),
                    "qvip" => "Q会员".to_string(),
                    "dvip" => "概念版日卡VIP".to_string(),
                    "ssvip" => "超级VIP".to_string(),
                    other if !other.is_empty() => format!("概念版{}", other.to_ascii_uppercase()),
                    _ => "概念版VIP".to_string(),
                };
                if Self::val_i64(row, &["is_vip"]) == 1 || Self::val_i64(row, &["is_paid_vip"]) == 1 {
                    push_item(label.clone(), Self::val_str(row, &["vip_end_time"]), pt.clone());
                }
                push_item(
                    format!("{label}(付费)"),
                    Self::val_str(row, &["paid_vip_expire_time"]),
                    format!("{pt}_paid"),
                );
            }
        }

        for extra in &snap.vip.user_info_vip_dates {
            push_item(extra.label.clone(), &extra.expire_time, extra.product_type.clone());
        }

        items.sort_by(|a, b| b.expire_time.cmp(&a.expire_time));
        let best = items.first().cloned();
        let is_vip = !items.is_empty()
            || Self::val_i64(d, &["is_vip"]) == 1
            || !matches!(Self::val_i64(d, &["vip_type"]), 0 | 5);
        let summary = VipDetailSummary {
            is_vip,
            product_name: best
                .as_ref()
                .map(|x| x.label.clone())
                .unwrap_or_else(|| if is_vip { "酷狗VIP" } else { "普通用户" }.into()),
            expire_time: best.map(|x| x.expire_time).unwrap_or_default(),
            items,
        };

        // 同步当月领取记录
        let today = beijing_date_string();
        let mut already_today = false;
        if snap.vip.last_claim_day != today {
            if let Ok(rec) = self.request_json(
                "GET",
                "https://gateway.kugou.com",
                "/youth/v1/activity/get_month_vip_record",
                &[],
                None,
                &[],
                false,
                false,
                false,
                false,
                None,
            ) {
                if let Some(arr) = rec.get("data").and_then(|x| x.get("list")).and_then(|x| x.as_array()) {
                    if arr
                        .iter()
                        .any(|r| Self::val_str(r, &["day"]) == today && Self::val_i64(r, &["receive_vip"]) == 1)
                    {
                        already_today = true;
                    }
                }
            }
        }

        self.store.update_state(|s| {
            s.vip.detail = Some(summary.clone());
            s.vip.updated_at = unix_millis();
            if already_today {
                s.vip.last_claim_day = today;
                s.vip.last_claim_status = "already".into();
                s.vip.last_claim_message = "今日概念版 VIP 已领取（同步自酷狗记录）".into();
            }
        });
        self.store.log(
            "INFO",
            "vip",
            &format!("已刷新 VIP: {} 至 {}", summary.product_name, summary.expire_time),
        );
        Some(summary)
    }

    /// 每日领取 1 天概念版听歌 VIP + 自动升级畅听 VIP（对齐 KuYin-main/auth.rs，含北京时间每日去重）
    pub fn claim_daily_vip(&self, force: bool) -> (bool, String) {
        let snap = self.store.state_snapshot();
        if !snap.auth.is_logged_in() {
            return (false, "请先登录酷狗概念版账号".into());
        }
        let today = beijing_date_string();
        if !force
            && snap.vip.last_claim_day == today
            && (snap.vip.last_claim_status == "claimed" || snap.vip.last_claim_status == "already")
        {
            return (
                true,
                if snap.vip.last_claim_message.is_empty() {
                    "今日已领取概念版 VIP".into()
                } else {
                    snap.vip.last_claim_message
                },
            );
        }

        if snap.device.mobile_dfid.is_empty() {
            let _ = self.register_dev(false, false);
        }
        let fresh = self.store.state_snapshot();
        let vip_dfid = if fresh.device.mobile_dfid.is_empty() {
            "-".to_string()
        } else {
            fresh.device.mobile_dfid.clone()
        };

        let res1 = self.request_json(
            "POST",
            "https://gateway.kugou.com",
            "/youth/v1/recharge/receive_vip_listen_song",
            &[
                ("source_id", "90139".into()),
                ("receive_day", today.clone()),
            ],
            None,
            &[
                ("Content-Type", "application/x-www-form-urlencoded"),
                ("User-Agent", VIP_CLAIM_UA),
            ],
            false,
            false,
            false,
            false,
            Some(&vip_dfid),
        );

        let body = match res1 {
            Ok(v) => v,
            Err(e) => return (false, format!("网络请求失败: {e}")),
        };
        let err_code = Self::val_i64(&body, &["error_code", "errcode"]);
        let err_msg = Self::val_str(&body, &["error_msg"]);

        let (ok, status, msg) = if Self::val_i64(&body, &["status"]) == 1 {
            (true, "claimed", "今日 1 天概念版听歌 VIP 领取成功".to_string())
        } else if err_code == 131001 {
            (true, "already", "今日 VIP 已领取，无需重复领取".to_string())
        } else if err_code == 20028 {
            (
                false,
                "risk",
                "触发酷狗风控 (20028)：请先在手机端酷狗概念版手动领取一次".to_string(),
            )
        } else {
            (
                false,
                "failed",
                if err_msg.is_empty() {
                    format!("领取未成功 (code={err_code})")
                } else {
                    format!("领取未成功：{err_msg} (code={err_code})")
                },
            )
        };

        let mut up_msg = String::new();
        let mut up_ok_day = false;
        if ok && fresh.settings.auto_upgrade_vip && (force || fresh.vip.last_upgrade_day != today) {
            if let Ok(up) = self.request_json(
                "POST",
                "https://gateway.kugou.com",
                "/youth/v1/listen_song/upgrade_vip_reward",
                &[
                    ("kugouid", fresh.auth.userid.to_string()),
                    ("ad_type", "1".into()),
                ],
                None,
                &[
                    ("Content-Type", "application/x-www-form-urlencoded"),
                    ("User-Agent", VIP_CLAIM_UA),
                ],
                false,
                false,
                false,
                false,
                Some(&vip_dfid),
            ) {
                if Self::val_i64(&up, &["status"]) == 1 {
                    up_ok_day = true;
                    up_msg = "已自动升级为概念版畅听 VIP".into();
                } else if Self::val_i64(&up, &["error_code", "errcode"]) == 131001 {
                    up_ok_day = true;
                }
            }
        }

        let final_msg = if up_msg.is_empty() {
            msg.clone()
        } else {
            format!("{msg}；{up_msg}")
        };
        self.store.update_state(|s| {
            s.vip.last_claim_status = status.into();
            s.vip.last_claim_message = msg;
            if ok {
                s.vip.last_claim_day = today.clone();
            }
            if up_ok_day {
                s.vip.last_upgrade_day = today.clone();
                s.vip.last_upgrade_message = up_msg;
            }
        });
        self.store
            .log("INFO", "vip", &format!("VIP领取: status={status}, code={err_code}, {final_msg}"));
        let _ = self.get_vip_detail();
        (ok, final_msg)
    }

    // ===== 歌单 =====
    pub fn get_user_playlists(&self) -> Result<Vec<PlaylistInfo>, String> {
        self.get_user_playlists_inner(true)
    }

    fn get_user_playlists_inner(&self, allow_refresh: bool) -> Result<Vec<PlaylistInfo>, String> {
        let snap = self.store.state_snapshot();
        if !snap.auth.is_logged_in() {
            return Err("请先登录账号".into());
        }
        let body = json!({
            "userid": snap.auth.userid,
            "token": snap.auth.token,
            "total_ver": 979,
            "type": 2,
            "page": 1,
            "pagesize": 100
        })
        .to_string();
        let v = self.request_json(
            "POST",
            "https://gateway.kugou.com",
            "/v7/get_all_list",
            &[
                ("plat", "1".into()),
                ("userid", snap.auth.userid.to_string()),
                ("token", snap.auth.token.clone()),
            ],
            Some((&body, "application/json;charset=utf-8")),
            &[("x-router", "cloudlist.service.kugou.com")],
            false,
            false,
            false,
            false,
            None,
        )?;
        let err_code = Self::val_i64(&v, &["error_code", "errcode"]);
        if allow_refresh
            && (err_code == 20018 || err_code == 20017)
            && !snap.auth.t1.is_empty()
            && self.refresh_token()
        {
            return self.get_user_playlists_inner(false);
        }
        let arr = v
            .get("data")
            .and_then(|d| d.get("info"))
            .and_then(|x| x.as_array())
            .ok_or_else(|| "获取歌单失败，请检查登录状态".to_string())?;
        let mut out = Vec::new();
        for p in arr {
            if Self::val_i64(p, &["is_del"]) != 0 {
                continue;
            }
            let listid = Self::val_i64(p, &["listid"]);
            let name = Self::val_str(p, &["name"]);
            let is_like = listid == 2 || Self::val_i64(p, &["is_def"]) == 2 || name == "我喜欢";
            let creator_uid = Self::val_i64(p, &["list_create_userid"]).max(0) as u64;
            let is_own = creator_uid == 0 || creator_uid == snap.auth.userid || Self::val_i64(p, &["type"]) == 0;
            let gid = Self::val_str(p, &["global_collection_id", "list_create_gid"]).to_string();
            let key = if !gid.is_empty() {
                format!("pl:{gid}")
            } else {
                format!("plid:{listid}")
            };
            out.push(PlaylistInfo {
                key,
                listid,
                gid,
                name: if name.is_empty() { "未命名歌单" } else { name }.into(),
                count: Self::val_i64(p, &["count"]).max(0) as u32,
                pic: Self::normalize_cover(Self::val_str(p, &["pic"]), 150),
                is_like,
                is_own,
                creator: Self::val_str(p, &["list_create_username"]).into(),
            });
        }
        out.sort_by(|a, b| b.is_like.cmp(&a.is_like).then_with(|| b.is_own.cmp(&a.is_own)));
        Ok(out)
    }

    pub fn get_playlist_tracks_page(
        &self,
        gid: &str,
        listid: i64,
        page: u32,
        pagesize: u32,
    ) -> Result<(Vec<TrackInfo>, usize), String> {
        let snap = self.store.state_snapshot();
        let mut tracks = Vec::new();
        let mut total = 0usize;

        if !gid.is_empty() {
            let begin_idx = (page.saturating_sub(1)) * pagesize;
            if let Ok(v) = self.request_json(
                "GET",
                "https://gateway.kugou.com",
                "/pubsongs/v2/get_other_list_file_nofilt",
                &[
                    ("area_code", "1".into()),
                    ("begin_idx", begin_idx.to_string()),
                    ("plat", "1".into()),
                    ("type", "1".into()),
                    ("mode", "1".into()),
                    ("personal_switch", "1".into()),
                    ("pagesize", pagesize.to_string()),
                    ("global_collection_id", gid.to_string()),
                    ("userid", snap.auth.userid.to_string()),
                    ("module", "CloudMusic".into()),
                    ("need_sort", "1".into()),
                    ("need_rd", "0".into()),
                ],
                None,
                &[],
                false,
                false,
                false,
                false,
                None,
            ) {
                let d = &v["data"];
                total = Self::val_i64(d, &["count"]).max(0) as usize;
                if let Some(arr) = d
                    .get("songs")
                    .or_else(|| d.get("info"))
                    .and_then(|x| x.as_array())
                {
                    tracks = arr.iter().filter_map(Self::normalize_track).collect();
                }
            }
        }

        if tracks.is_empty() && listid > 0 && snap.auth.is_logged_in() {
            let body = json!({
                "listid": listid,
                "userid": snap.auth.userid.to_string(),
                "type": 0,
                "page": page.max(1),
                "pagesize": pagesize.clamp(1, 300),
                "area_code": 1,
                "allplatform": 1,
                "show_cover": 1,
                "token": snap.auth.token
            })
            .to_string();
            if let Ok(v) = self.request_json(
                "POST",
                "https://gateway.kugou.com",
                "/v4/get_list_all_file_v3",
                &[],
                Some((&body, "application/json;charset=utf-8")),
                &[("x-router", "cloudlist.service.kugou.com")],
                false,
                false,
                false,
                false,
                None,
            ) {
                let d = &v["data"];
                total = Self::val_i64(d, &["count"]).max(0) as usize;
                if let Some(arr) = d.get("info").and_then(|x| x.as_array()) {
                    tracks = arr.iter().rev().filter_map(Self::normalize_track).collect();
                }
            }
        }

        Ok((tracks.clone(), total.max(tracks.len())))
    }

    pub fn add_song_to_playlist(&self, listid: i64, track: &TrackInfo) -> Result<(), String> {
        let snap = self.store.state_snapshot();
        if !snap.auth.is_logged_in() || listid <= 0 {
            return Err("请先登录账号".into());
        }
        let now_sec = unix_secs();
        let full_name = if track.artist.is_empty() {
            track.name.clone()
        } else {
            format!("{} - {}", track.artist, track.name)
        };
        let aid = track.album_id.parse::<i64>().unwrap_or(0);
        let body = json!({
            "userid": snap.auth.userid,
            "token": snap.auth.token,
            "listid": listid,
            "list_ver": 0,
            "type": 0,
            "slow_upload": 1,
            "scene": "false;null",
            "data": [{
                "number": 1,
                "name": full_name,
                "hash": track.hash,
                "size": track.size128,
                "sort": 0,
                "timelen": (track.duration as u64) * 1000,
                "bitrate": 128,
                "album_id": aid,
                "mixsongid": track.mixsongid
            }]
        })
        .to_string();
        let params = [
            ("last_time", now_sec.to_string()),
            ("last_area", "gztx".into()),
            ("userid", snap.auth.userid.to_string()),
            ("token", snap.auth.token.clone()),
        ];
        let v = self.request_json(
            "POST",
            "https://gateway.kugou.com",
            "/cloudlist.service/v6/add_song",
            &params,
            Some((&body, "application/json;charset=utf-8")),
            &[],
            false,
            false,
            false,
            false,
            None,
        )?;
        if Self::val_i64(&v, &["status"]) == 1 {
            Ok(())
        } else {
            Err(Self::val_str(&v, &["error_msg"]).to_string())
        }
    }

    // ===== 红心 Radio & 每日推荐 =====
    pub fn pull_radio(
        &self,
        channel: &str,
        action: &str,
        song_pool_id: i32,
        feedback: Option<&TrackInfo>,
        playtime: u64,
        mark_list: &str,
        remain: usize,
        curr_mixids: &[i64],
    ) -> RadioPullResult {
        if channel == "daily" {
            let uid = self.store.state_snapshot().auth.userid;
            let body = json!({ "platform": "android", "userid": uid }).to_string();
            if let Ok(v) = self.request_json(
                "POST",
                "https://gateway.kugou.com",
                "/everyday_song_recommend",
                &[("platform", "android".into())],
                Some((&body, "application/json;charset=utf-8")),
                &[("x-router", "everydayrec.service.kugou.com")],
                false,
                false,
                false,
                false,
                None,
            ) {
                let tracks: Vec<TrackInfo> = v
                    .get("data")
                    .and_then(|d| d.get("song_list").or_else(|| d.get("list")))
                    .and_then(|x| x.as_array())
                    .map(|arr| arr.iter().filter_map(Self::normalize_track).collect())
                    .unwrap_or_default();
                if !tracks.is_empty() {
                    return RadioPullResult {
                        ok: true,
                        tracks,
                        mark_list: String::new(),
                        error: None,
                    };
                }
            }
            return self.pull_radio("normal", "login", song_pool_id, None, 0, "", 0, &[]);
        }

        if channel == "heart" {
            let snap = self.store.state_snapshot();
            let mut obj = serde_json::Map::new();
            if !snap.auth.token.is_empty() {
                obj.insert("token".into(), json!(snap.auth.token));
            }
            if !curr_mixids.is_empty() {
                let joined: Vec<String> = curr_mixids
                    .iter()
                    .filter(|&&n| n > 0)
                    .map(|n| n.to_string())
                    .collect();
                if !joined.is_empty() {
                    obj.insert("curr_mixidlist".into(), json!(joined.join(",")));
                }
            }
            let body = Value::Object(obj).to_string();
            if let Ok(v) = self.request_json(
                "POST",
                "https://gateway.kugou.com",
                "/singlecardrec.service/heart_radio_recommend",
                &[("card_id", "10".into())],
                Some((&body, "application/json;charset=utf-8")),
                &[],
                false,
                false,
                false,
                false,
                None,
            ) {
                let d = &v["data"];
                let tracks: Vec<TrackInfo> = d
                    .get("song_list")
                    .or_else(|| d.get("list"))
                    .or(Some(d))
                    .and_then(|x| x.as_array())
                    .map(|arr| arr.iter().filter_map(Self::normalize_track).collect())
                    .unwrap_or_default();
                if !tracks.is_empty() {
                    return RadioPullResult {
                        ok: true,
                        tracks,
                        mark_list: String::new(),
                        error: None,
                    };
                }
            }
            return self.pull_radio("normal", "login", song_pool_id, None, 0, "", 0, &[]);
        }

        let snap = self.store.state_snapshot();
        let now_sec = unix_secs();
        let norm_mode = match channel {
            "small" | "peak" | "radio" => channel,
            _ => "normal",
        };
        let mut obj = json!({
            "appid": 3116,
            "clientver": 11440,
            "clienttime": now_sec,
            "mid": snap.device.mid,
            "action": if action.is_empty() { "play" } else { action },
            "recommend_source_locked": 0,
            "song_pool_id": song_pool_id,
            "callerid": 0,
            "m_type": 1,
            "platform": "android",
            "area_code": 1,
            "remain_songcnt": remain,
            "is_overplay": 0,
            "mode": norm_mode,
            "playlist_ver": 2,
            "fakem": "ca981cfc583a4c37f28d2d49000013c16a0a",
            "key": sign_params_key(&now_sec.to_string())
        });
        if let Some(m) = obj.as_object_mut() {
            if snap.auth.userid > 0 {
                m.insert("userid".into(), json!(snap.auth.userid));
                m.insert("kguid".into(), json!(snap.auth.userid));
            }
            if !snap.auth.token.is_empty() {
                m.insert("token".into(), json!(snap.auth.token));
            }
            if let Some(ft) = feedback {
                if !ft.hash.is_empty() {
                    m.insert("hash".into(), json!(ft.hash));
                }
                if ft.mixsongid > 0 {
                    m.insert("songid".into(), json!(ft.mixsongid.to_string()));
                    m.insert("mixsongid".into(), json!(ft.mixsongid));
                }
            }
            if playtime > 0 {
                m.insert("playtime".into(), json!(playtime));
            }
            if !mark_list.is_empty() {
                m.insert("mark_list".into(), json!(mark_list));
            }
        }
        let body = obj.to_string();
        match self.request_json(
            "POST",
            "https://gateway.kugou.com",
            "/v2/personal_recommend",
            &[],
            Some((&body, "application/json;charset=utf-8")),
            &[("x-router", "persnfm.service.kugou.com")],
            false,
            false,
            false,
            false,
            None,
        ) {
            Ok(v) => {
                let d = v.get("data").unwrap_or(&v);
                let arr = d
                    .as_array()
                    .or_else(|| d.get("song_list").and_then(|x| x.as_array()))
                    .or_else(|| d.get("list").and_then(|x| x.as_array()))
                    .or_else(|| d.get("data").and_then(|x| x.as_array()));
                let tracks: Vec<TrackInfo> = arr
                    .map(|a| a.iter().filter_map(Self::normalize_track).collect())
                    .unwrap_or_default();
                let next_mark = Self::val_str(d, &["mark_list"]).to_string();
                RadioPullResult {
                    ok: !tracks.is_empty() || Self::val_i64(&v, &["status"]) == 1,
                    tracks,
                    mark_list: next_mark,
                    error: None,
                }
            }
            Err(e) => RadioPullResult {
                ok: false,
                tracks: Vec::new(),
                mark_list: String::new(),
                error: Some(e),
            },
        }
    }

    // ===== 搜索 =====
    pub fn search_songs(&self, keyword: &str, page: u32, pagesize: u32) -> Result<Vec<TrackInfo>, String> {
        let kw = keyword.trim();
        if kw.is_empty() {
            return Ok(Vec::new());
        }
        let v = self.request_json(
            "GET",
            "https://gateway.kugou.com",
            "/v2/search/song",
            &[
                ("keyword", kw.into()),
                ("page", page.max(1).to_string()),
                ("pagesize", pagesize.clamp(1, 50).to_string()),
                ("platform", "AndroidFilter".into()),
                ("iscorrection", "1".into()),
                ("privilegefilter", "0".into()),
                ("area_code", "1".into()),
                ("dopicfull", "1".into()),
                ("clientver", "201".into()),
            ],
            None,
            &[("x-router", "complexsearch.kugou.com")],
            false,
            false,
            false,
            false,
            None,
        )?;
        Ok(v.get("data")
            .and_then(|d| d.get("lists"))
            .and_then(|x| x.as_array())
            .map(|arr| arr.iter().filter_map(Self::normalize_track).collect())
            .unwrap_or_default())
    }

    // ===== 双通道播放直链（对齐 KuYin-main：授权 /tracker/v5/url + /v5/url + 精准同曲兜底） =====
    fn ensure_verify_auth(&self) -> String {
        let now = unix_secs();
        if let Ok(g) = self.verify_auth.lock() {
            if !g.0.is_empty() && now.saturating_sub(g.1) < 7200 {
                return g.0.clone();
            }
        }
        if let Ok(v) = self.request_json(
            "GET",
            "https://gateway.kugou.com",
            "/v1/user_verify",
            &[("module_id", "51".into())],
            None,
            &[("x-router", "trackercdngz.kugou.com")],
            false,
            false,
            false,
            false,
            None,
        ) {
            let auth = Self::val_str(&v["data"], &["auth"]).to_string();
            if !auth.is_empty() {
                if let Ok(mut g) = self.verify_auth.lock() {
                    *g = (auth.clone(), now);
                }
                return auth;
            }
        }
        String::new()
    }

    fn invalidate_verify_auth(&self) {
        if let Ok(mut g) = self.verify_auth.lock() {
            g.0.clear();
            g.1 = 0;
        }
    }

    fn extract_mp3_urls(v: &Value) -> (Vec<String>, String) {
        let target = v.get("data").filter(|x| x.is_object()).unwrap_or(v);
        let ext = Self::val_str(target, &["extName"]).to_ascii_lowercase();
        if ext == "ogg" || ext == "mp4" {
            return (Vec::new(), ext);
        }
        let mut urls = Vec::new();
        let mut push_url = |s: &str| {
            if !s.starts_with("http") {
                return;
            }
            let path = s.split('?').next().unwrap_or(s).to_ascii_lowercase();
            if path.ends_with(".ogg") || path.ends_with(".mp4") {
                return;
            }
            if !urls.iter().any(|u| u == s) {
                urls.push(s.to_string());
            }
        };
        if let Some(arr) = target.get("url").and_then(|x| x.as_array()) {
            for item in arr {
                if let Some(s) = item.as_str() {
                    push_url(s);
                }
            }
        } else if let Some(s) = target.get("url").and_then(|x| x.as_str()) {
            push_url(s);
        }
        if let Some(arr) = target
            .get("backupUrl")
            .or_else(|| target.get("backup_url"))
            .and_then(|x| x.as_array())
        {
            for item in arr {
                if let Some(s) = item.as_str() {
                    push_url(s);
                }
            }
        }
        (urls, if ext.is_empty() { "mp3".into() } else { ext })
    }

    pub fn get_song_url(&self, track: &TrackInfo, quality: &str, allow_alt_search: bool) -> SongUrlResult {
        self.get_song_url_inner(track, quality, allow_alt_search, true)
    }

    fn get_song_url_inner(
        &self,
        track: &TrackInfo,
        quality: &str,
        allow_alt_search: bool,
        allow_token_refresh: bool,
    ) -> SongUrlResult {
        let clean_hash = track.hash.trim().to_ascii_lowercase();
        if clean_hash.is_empty() {
            return SongUrlResult {
                ok: false,
                urls: Vec::new(),
                ext: "mp3".into(),
                is_trial: false,
                notice: None,
                error: Some("歌曲 hash 为空".into()),
            };
        }

        let snap = self.store.state_snapshot();
        let req_q = if quality == "320" { "320" } else { "128" };
        let mut dfid = if !snap.device.mobile_dfid.is_empty() {
            snap.device.mobile_dfid.clone()
        } else {
            random_alnum(24, false)
        };
        let alb_id = track.album_id.parse::<i64>().unwrap_or(0).to_string();
        let audio_id = track.album_audio_id.to_string();

        // 通道 1：KuYin 双步授权 /v1/authorization + /tracker/v5/url（兼容概念版 VIP 且避免 OGG）
        let verify_auth = self.ensure_verify_auth();
        let (song_auth, open_time) = if !verify_auth.is_empty() {
            match self.request_json(
                "GET",
                "https://gateway.kugou.com",
                "/v1/authorization",
                &[
                    ("authorization", verify_auth),
                    ("module_id", "51".into()),
                    ("album_audio_id", audio_id.clone()),
                    ("clientver", "11561".into()),
                    ("hash", clean_hash.clone()),
                ],
                None,
                &[("x-router", "trackercdngz.kugou.com")],
                false,
                false,
                false,
                false,
                Some(&dfid),
            ) {
                Ok(v) => {
                    let sa = Self::val_str(&v["data"], &["auth"]).to_string();
                    if sa.is_empty() && Self::val_i64(&v, &["status"]) != 1 {
                        self.invalidate_verify_auth();
                    }
                    (sa, Self::val_i64(&v["data"], &["open_time"]).to_string())
                }
                Err(_) => (String::new(), "0".into()),
            }
        } else {
            (String::new(), "0".into())
        };

        if let Ok(v) = self.request_json(
            "GET",
            "https://gateway.kugou.com",
            "/tracker/v5/url",
            &[
                ("album_id", alb_id.clone()),
                ("area_code", "1".into()),
                ("module", String::new()),
                ("hash", clean_hash.clone()),
                ("need_m", "0".into()),
                ("ssa_flag", "is_fromtrack".into()),
                ("version", "11430".into()),
                ("open_time", open_time),
                ("ptype", "0".into()),
                ("page_id", "967177915".into()),
                ("auth", song_auth),
                ("mtype", "0".into()),
                ("quality", req_q.into()),
                ("album_audio_id", audio_id.clone()),
                ("behavior", "play".into()),
                ("pid", "411".into()),
                ("module_id", "51".into()),
                ("cmd", "26".into()),
                ("ppage_id", "356753938,823673182,967485191".into()),
                ("clientver", "11561".into()),
                ("pidversion", "3001".into()),
                ("cdnBackup", "1".into()),
            ],
            None,
            &[],
            false,
            false,
            false,
            true,
            Some(&dfid),
        ) {
            let (urls, ext) = Self::extract_mp3_urls(&v);
            if !urls.is_empty() {
                return SongUrlResult {
                    ok: true,
                    urls,
                    ext,
                    is_trial: false,
                    notice: None,
                    error: None,
                };
            }
        }

        // 通道 2：标准 /v5/url
        let call_v5 = |q: &str, free_part: &str, use_dfid: &str| {
            self.request_json(
                "GET",
                "https://gateway.kugou.com",
                "/v5/url",
                &[
                    ("album_id", alb_id.clone()),
                    ("area_code", "1".into()),
                    ("hash", clean_hash.clone()),
                    ("ssa_flag", "is_fromtrack".into()),
                    ("version", "11430".into()),
                    ("page_id", "967177915".into()),
                    ("quality", q.into()),
                    ("album_audio_id", audio_id.clone()),
                    ("behavior", "play".into()),
                    ("pid", "411".into()),
                    ("cmd", "26".into()),
                    ("pidversion", "3001".into()),
                    ("IsFreePart", free_part.into()),
                    ("ppage_id", "356753938,823673182,967485191".into()),
                    ("cdnBackup", "1".into()),
                    ("module", String::new()),
                    ("clientver", "11430".into()),
                ],
                None,
                &[("x-router", "trackercdn.kugou.com")],
                false,
                false,
                false,
                true,
                Some(use_dfid),
            )
        };

        let mut last_v = call_v5(req_q, "0", &dfid).unwrap_or(Value::Null);
        let (mut urls, mut ext) = Self::extract_mp3_urls(&last_v);

        if urls.is_empty() && Self::val_i64(&last_v, &["error_code", "errcode"]) == 20028 {
            if let Ok(anon_dfid) = self.register_dev(false, true) {
                dfid = anon_dfid;
                last_v = call_v5(req_q, "0", &dfid).unwrap_or(Value::Null);
                let res = Self::extract_mp3_urls(&last_v);
                urls = res.0;
                ext = res.1;
            }
        }
        if urls.is_empty() && req_q != "128" {
            last_v = call_v5("128", "0", &dfid).unwrap_or(Value::Null);
            let res = Self::extract_mp3_urls(&last_v);
            urls = res.0;
            ext = res.1;
        }
        if !urls.is_empty() {
            return SongUrlResult {
                ok: true,
                urls,
                ext,
                is_trial: false,
                notice: None,
                error: None,
            };
        }

        let err_code = Self::val_i64(&last_v, &["error_code", "errcode"]);
        if err_code == 20018 || err_code == 20017 {
            if allow_token_refresh && !snap.auth.t1.is_empty() && self.refresh_token() {
                return self.get_song_url_inner(track, quality, allow_alt_search, false);
            }
            self.store.update_state(|s| s.auth.session_expired = true);
            return SongUrlResult {
                ok: false,
                urls: Vec::new(),
                ext: "mp3".into(),
                is_trial: false,
                notice: None,
                error: Some("登录态已失效 (20018)，请重新登录".into()),
            };
        }

        // 通道 3：原歌单旧版权哈希 status=3 受限时，严格按「歌名核心+歌手+时长」评分匹配酷狗同曲可播版本，
        // 绝不把完全无关的歌曲误匹配并污染本地缓存！
        if allow_alt_search && Self::val_i64(&last_v, &["status"]) == 3 && !track.name.is_empty() {
            if let Ok(cands) = self.search_songs(&format!("{} {}", track.artist, track.name), 1, 10) {
                let mut scored: Vec<(i32, TrackInfo)> = cands
                    .into_iter()
                    .filter(|c| !c.hash.eq_ignore_ascii_case(&track.hash) && c.privilege != 5)
                    .filter_map(|c| score_alt_candidate(track, &c).map(|sc| (sc, c)))
                    .collect();
                scored.sort_by(|a, b| b.0.cmp(&a.0));
                for (_, alt) in scored.into_iter().take(3) {
                    let alt_res = self.get_song_url_inner(&alt, req_q, false, false);
                    if alt_res.ok && !alt_res.is_trial {
                        self.store.log(
                            "INFO",
                            "stream",
                            &format!(
                                "原版版权受限(status=3)，已切换酷狗可播版本: {} - {}",
                                alt.artist, alt.name
                            ),
                        );
                        return SongUrlResult {
                            notice: Some(format!("原版受限，已自动切至可播版本：{}", alt.name)),
                            ..alt_res
                        };
                    }
                }
            }
        }

        // 通道 4：试听片段
        if let Ok(tv) = call_v5("128", "1", &dfid) {
            let (t_urls, t_ext) = Self::extract_mp3_urls(&tv);
            if !t_urls.is_empty() {
                return SongUrlResult {
                    ok: true,
                    urls: t_urls,
                    ext: t_ext,
                    is_trial: true,
                    notice: Some("试听60s · 请登录并领取今日概念版 VIP 播完整版".into()),
                    error: None,
                };
            }
        }

        let err = if Self::val_i64(&last_v, &["status"]) == 3 {
            "该版本在酷狗服务端已版权受限 (status=3)，暂未找到匹配的可播版本"
        } else {
            "该歌曲需要 VIP 权限，请确认已登录并领取今日概念版 VIP"
        };
        SongUrlResult {
            ok: false,
            urls: Vec::new(),
            ext: "mp3".into(),
            is_trial: false,
            notice: None,
            error: Some(err.into()),
        }
    }

    // ===== 按需歌词（LRC 优先，KRC 异或+Zlib 解码回退，最多尝试前 3 个候选） =====
    pub fn get_lyrics(&self, track: &TrackInfo) -> Result<String, String> {
        let search = self.request_json(
            "GET",
            "https://krcs.kugou.com",
            "/search",
            &[
                ("ver", "1".into()),
                ("man", "yes".into()),
                ("client", "mobi".into()),
                ("duration", ((track.duration as u64) * 1000).to_string()),
                ("hash", track.hash.to_ascii_uppercase()),
                ("keyword", format!("{} - {}", track.artist, track.name)),
            ],
            None,
            &[],
            false,
            true,
            true,
            false,
            None,
        )?;
        let cands = search
            .get("candidates")
            .and_then(|x| x.as_array())
            .filter(|a| !a.is_empty())
            .ok_or_else(|| "暂无歌词".to_string())?;

        for cand in cands.iter().take(3) {
            let id = cand
                .get("id")
                .map(|v| v.as_str().map(|s| s.to_string()).unwrap_or_else(|| v.to_string()))
                .unwrap_or_default();
            let key = Self::val_str(cand, &["accesskey"]).to_string();
            if id.is_empty() || key.is_empty() {
                continue;
            }

            for fmt in ["lrc", "krc"] {
                if let Ok(dl) = self.request_json(
                    "GET",
                    "https://lyrics.kugou.com",
                    "/download",
                    &[
                        ("ver", "1".into()),
                        ("client", "pc".into()),
                        ("id", id.clone()),
                        ("accesskey", key.clone()),
                        ("fmt", fmt.into()),
                        ("charset", "utf8".into()),
                    ],
                    None,
                    &[],
                    false,
                    true,
                    true,
                    false,
                    None,
                ) {
                    let content = Self::val_str(&dl, &["content"]);
                    if content.is_empty() {
                        continue;
                    }
                    if fmt == "lrc" {
                        if let Ok(bytes) = BASE64_STANDARD.decode(content) {
                            let s = String::from_utf8_lossy(&bytes)
                                .trim_start_matches('\u{feff}')
                                .to_string();
                            if !s.trim().is_empty() {
                                return Ok(s);
                            }
                        }
                    } else if let Ok(s) = decode_krc_lyrics(content) {
                        if !s.trim().is_empty() {
                            return Ok(s);
                        }
                    }
                }
            }
        }
        Err("歌词下载失败".into())
    }
}

fn strip_brackets(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0u32;
    for ch in s.chars() {
        match ch {
            '(' | '（' | '[' | '【' => depth = depth.saturating_add(1),
            ')' | '）' | ']' | '】' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

fn normalize_core_title(s: &str) -> String {
    let clean_chars = |input: &str| -> String {
        input
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect()
    };
    let stripped = clean_chars(&strip_brackets(s));
    if stripped.is_empty() {
        clean_chars(s)
    } else {
        stripped
    }
}

fn artist_tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let lower = s.to_lowercase();
    for part in lower.split(|c: char| matches!(c, '、' | ',' | '，' | '/' | '&' | '+' | ';' | '；')) {
        let tok: String = part.chars().filter(|c| c.is_alphanumeric()).collect();
        if !tok.is_empty() && tok != "未知歌手" {
            out.push(tok);
        }
    }
    out
}

fn contains_any(hay: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| hay.contains(n))
}

/// 严格评估 status=3 版权受限时的替代候选匹配度；返回 None 表示拒绝（防止串歌污染缓存）
pub fn score_alt_candidate(orig: &TrackInfo, cand: &TrackInfo) -> Option<i32> {
    let orig_core = normalize_core_title(&orig.name);
    let cand_core = normalize_core_title(&cand.name);
    if orig_core.is_empty() || cand_core.is_empty() {
        return None;
    }

    let orig_name_l = orig.name.to_lowercase();
    let cand_name_l = cand.name.to_lowercase();
    let orig_art_l = orig.artist.to_lowercase();
    let cand_art_l = cand.artist.to_lowercase();

    // 1. 过滤伴奏 / 纯音乐 / 铃声（原曲本身除外）
    let inst_kw = ["伴奏", "纯音乐", "instrumental", "karaoke", "铃声", "片段"];
    if contains_any(&cand_name_l, &inst_kw) && !contains_any(&orig_name_l, &inst_kw) {
        return None;
    }

    // 2. 核心歌名必须真实匹配
    let mut score = 0i32;
    let orig_chars = orig_core.chars().count();
    let cand_chars = cand_core.chars().count();
    if cand_core == orig_core {
        score += 60;
    } else {
        let min_c = orig_chars.min(cand_chars);
        let max_c = orig_chars.max(cand_chars);
        if min_c >= 2
            && min_c * 2 >= max_c
            && (cand_core.contains(&orig_core) || orig_core.contains(&cand_core))
        {
            score += 35;
        } else {
            return None;
        }
    }

    // 3. 歌手匹配校验
    let orig_toks = artist_tokens(&orig.artist);
    let cand_toks = artist_tokens(&cand.artist);
    let artist_match = if orig_toks.is_empty() {
        true
    } else {
        orig_toks.iter().any(|ot| {
            cand_toks.iter().any(|ct| {
                ct == ot
                    || (ot.chars().count() >= 2 && ct.contains(ot.as_str()))
                    || (ct.chars().count() >= 2 && ot.contains(ct.as_str()))
            })
        })
    };

    if artist_match {
        score += 50;
    } else {
        // 1~2 字极短歌名（如「她」）若歌手完全不符，几乎必为不同歌曲，直接拒绝
        if orig_chars <= 2 {
            return None;
        }
        score -= 25;
    }

    // 4. 降低 DJ / Remix / 翻唱 / 变速版本优先级，优先原唱或现场版
    let remix_kw = ["dj", "remix", "翻唱", "cover", "sped up", "变速", "咚鼓"];
    let orig_is_remix = contains_any(&orig_name_l, &remix_kw) || contains_any(&orig_art_l, &remix_kw);
    let cand_is_remix = contains_any(&cand_name_l, &remix_kw) || contains_any(&cand_art_l, &remix_kw);
    if cand_is_remix && !orig_is_remix {
        score -= 25;
    }
    let live_kw = ["live", "现场", "音乐节", "演唱会"];
    let cand_is_live = contains_any(&cand_name_l, &live_kw);
    if cand_is_live && !contains_any(&orig_name_l, &live_kw) {
        score -= 5;
    }

    // 5. 时长一致性校验
    if orig.duration >= 30 && cand.duration >= 30 {
        let diff = (orig.duration as i32 - cand.duration as i32).abs();
        let ratio = diff as f64 / orig.duration as f64;
        let max_ratio = if artist_match && cand_is_live { 0.80 } else { 0.50 };
        if ratio > max_ratio && diff > 60 {
            return None;
        }
        if diff <= 15 {
            score += 15;
        } else if diff <= 35 {
            score += 5;
        }
    }

    if score >= 45 {
        Some(score)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(artist: &str, name: &str, dur: u32) -> TrackInfo {
        TrackInfo {
            hash: "TEST".into(),
            artist: artist.into(),
            name: name.into(),
            duration: dur,
            ..Default::default()
        }
    }

    #[test]
    fn test_alt_candidate_rejects_wrong_song() {
        // 真实线上日志事故回归测试：不可撤销乐队 - 她 绝不能匹配到 李同学yy - 不可撤销乐队
        let orig = mk("不可撤销乐队", "她", 268);
        let wrong = mk("李同学yy", "不可撤销乐队", 250);
        assert!(score_alt_candidate(&orig, &wrong).is_none());

        // 极短歌名但歌手不符也必须拒绝
        let wrong_artist = mk("某翻唱", "她", 265);
        assert!(score_alt_candidate(&orig, &wrong_artist).is_none());

        // 同歌手同歌名现场版应高分通过
        let orig_wq = mk("万能青年旅店", "十万嬉皮", 285);
        let live_wq = mk("万能青年旅店", "十万嬉皮(08年现场)", 292);
        let sc = score_alt_candidate(&orig_wq, &live_wq).expect("same artist live should match");
        assert!(sc >= 100);

        // 带标点与括号的纯音乐应匹配，但伴奏版对原曲应拒绝
        let orig_inst = mk("404Hz", "空山野马 (纯音乐)", 180);
        let alt_inst = mk("404Hz、旋律中转站", "空山·野马 (氛围版)", 185);
        assert!(score_alt_candidate(&orig_inst, &alt_inst).is_some());

        let orig_vocal = mk("周杰伦", "晴天", 269);
        let karaoke = mk("周杰伦", "晴天 (伴奏)", 269);
        assert!(score_alt_candidate(&orig_vocal, &karaoke).is_none());
    }
}
