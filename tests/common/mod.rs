//! Starts the real binary and talks raw HTTP/1.1 to it.
#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};

use serde_json::Value;

pub struct Server {
    pub child: Child,
    pub addr: String,
}

/// Kills the server with `SIGKILL`, and waits for it to go.
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn start() -> Server {
    start_with(|_| {})
}

/// Starts the server with `MYBUDGET_DATA` set to `dir`.
pub fn start_on(dir: &std::path::Path) -> Server {
    start_with(|c| {
        c.env("MYBUDGET_DATA", dir);
    })
}

/// Starts the server after letting `configure` adjust its command, such as
/// its environment or stdin.
pub fn start_with(configure: impl FnOnce(&mut Command)) -> Server {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mybudget-server"));
    command
        .env("MYBUDGET_ADDR", "127.0.0.1:0")
        .stdout(Stdio::piped());
    configure(&mut command);
    let mut child = command.spawn().unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let addr = line
        .trim()
        .strip_prefix("listening on ")
        .unwrap()
        .to_string();
    Server { child, addr }
}

pub struct Resp {
    pub status: u16,
    pub headers: String,
    pub body: String,
}

impl Resp {
    pub fn json(&self) -> Value {
        assert!(
            self.headers
                .to_ascii_lowercase()
                .contains("content-type: application/json"),
            "{}",
            self.headers
        );
        serde_json::from_str(&self.body).unwrap()
    }
}

pub fn req(s: &Server, method: &str, path: &str, body: Option<&[u8]>) -> Resp {
    let mut stream = TcpStream::connect(&s.addr).unwrap();
    let body = body.unwrap_or(b"");
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(body).unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let raw = String::from_utf8(raw).unwrap();
    let (headers, body) = raw.split_once("\r\n\r\n").unwrap();
    let status = headers[9..12].parse().unwrap();
    Resp {
        status,
        headers: headers.to_string(),
        body: body.to_string(),
    }
}

pub fn err(r: &Resp, status: u16) {
    assert_eq!(r.status, status, "{}", r.body);
    assert!(!r.json()["error"].as_str().unwrap().is_empty());
}

pub fn get(s: &Server, path: &str) -> Resp {
    req(s, "GET", path, None)
}

pub fn post(s: &Server, path: &str, body: &str) -> Resp {
    req(s, "POST", path, Some(body.as_bytes()))
}

pub fn patch(s: &Server, path: &str, body: &str) -> Resp {
    req(s, "PATCH", path, Some(body.as_bytes()))
}

pub fn delete(s: &Server, path: &str) -> Resp {
    req(s, "DELETE", path, None)
}

/// Expects `status` and returns the JSON body.
pub fn expect(r: Resp, status: u16) -> Value {
    assert_eq!(r.status, status, "{}", r.body);
    r.json()
}

/// The id of the object `v` describes (SPEC 3.5): a JSON integer. It prints
/// as its digits, so it can go into a path with `{}`, and into a body as is.
pub fn id(v: &Value) -> Value {
    v["id"].clone()
}

/// A plan's id, the UUID string (SPEC 3.5), of the plan `v` describes.
pub fn plan_id(v: &Value) -> String {
    v["id"].as_str().unwrap().to_string()
}

pub fn new_plan(s: &Server) -> String {
    plan_id(&expect(post(s, "/plans", r#"{"name": "Household"}"#), 201))
}

/// A month's `uncategorized` entry (SPEC 16.3) when nothing is uncategorized.
pub fn no_uncategorized() -> Value {
    serde_json::json!({"category_id": null, "assigned": 0, "activity": 0, "available": 0,
                       "cash_overspending": 0, "credit_overspending": 0,
                       "target": null, "due": null, "underfunded": null})
}

/// SPEC 17.6's file, in Windows-1252.
pub const FILE: &str = "OFXHEADER:100\r\nDATA:OFXSGML\r\nVERSION:102\r\nENCODING:USASCII\r\nCHARSET:1252\r\n\r\n\
<OFX>\n\
<SIGNONMSGSRSV1><SONRS><STATUS><CODE>0<SEVERITY>INFO</STATUS></SONRS></SIGNONMSGSRSV1>\n\
<BANKMSGSRSV1><STMTTRNRS><TRNUID>1<STMTRS>\n\
<CURDEF>USD\n\
<BANKACCTFROM><BANKID>021000021<ACCTID>000123456789<ACCTTYPE>CHECKING</BANKACCTFROM>\n\
<BANKTRANLIST><DTSTART>20261001<DTEND>20261031\n\
<STMTTRN><TRNTYPE>DEBIT<DTPOSTED>20261005120000.000[-5:EST]<TRNAMT>-120.00\n\
<FITID>202610050001<NAME>CORNER SHOP #42<MEMO>POS PURCHASE</STMTTRN>\n\
<STMTTRN><TRNTYPE>CREDIT<DTPOSTED>20261015<TRNAMT>1800.00<FITID>202610150001\n\
<NAME>ACME PAYROLL</STMTTRN>\n\
<STMTTRN><TRNTYPE>DEBIT<DTPOSTED>20261020<TRNAMT>-64.99<FITID>202610200001\n\
<NAME>CITY POWER & LIGHT</STMTTRN>\n\
</BANKTRANLIST>\n\
<LEDGERBAL><BALAMT>4115.01<DTASOF>20261031</LEDGERBAL>\n\
</STMTRS></STMTTRNRS></BANKMSGSRSV1>\n\
</OFX>\n";

/// A file as a request body gives it (SPEC 17.1).
pub fn encode(file: &[u8]) -> String {
    base64::Engine::encode(&base64::engine::general_purpose::STANDARD, file)
}
