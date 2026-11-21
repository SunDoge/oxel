use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

const SOURCE: &str = r#"
use Net::Http::{client, get, get_text, post_json, stream};
use System::TimeSpan;
use System.IO::{File, StreamReader};
use System.Threading::CancellationTokenSource;

async fn main(args: string[]) {
    let url = args[0];
    using transport = client(TimeSpan.FromSeconds(5.0)) {
        using deadline = new CancellationTokenSource(TimeSpan.FromSeconds(12.0)) {
            let token = deadline.Token;
            using response = get(transport, url + "/stream", token).await {
                assert(response.StatusCode as i32 == 200);
                File.WriteAllText("headers-ready", "");
                using reader = new StreamReader(stream(response, token).await) {
                    assert(reader.ReadToEndAsync(token).await == "hello");
                }
            }
            using response = post_json(transport, url + "/json", "{\"value\":30}", token).await {
                assert(response.StatusCode as i32 == 422);
                assert(response.Content.ReadAsStringAsync(token).await == "rejected");
            }
            assert(get_text(transport, url + "/text", token).await == "done");
        }
        using canceled = new CancellationTokenSource() {
            canceled.Cancel();
            let mut observed = false;
            try {
                get_text(transport, url + "/canceled", canceled.Token).await;
            } catch (_: System.OperationCanceledException) {
                observed = true;
            }
            assert(observed);
        }
    }
}
"#;

fn response(mut socket: &TcpStream, status: &str, body: &[u8]) {
    write!(
        socket,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .unwrap();
    socket.write_all(body).unwrap();
}

fn serve(listener: TcpListener, ready: &Path) {
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    for expected in ["GET /stream ", "POST /json ", "GET /text "] {
        let socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "expected {expected}");
                    thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("{error}"),
            }
        };
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut input = BufReader::new(&socket);
        let mut line = String::new();
        input.read_line(&mut line).unwrap();
        assert!(line.starts_with(expected), "{line:?}");
        let mut length = 0;
        let mut json = false;
        loop {
            line.clear();
            assert!(input.read_line(&mut line).unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            let header = line.to_ascii_lowercase();
            if let Some(value) = header.strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
            json |= header.starts_with("content-type: application/json");
        }
        match expected {
            "GET /stream " => {
                (&socket)
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\n")
                    .unwrap();
                // A client that waits for the response body cannot signal this.
                while !ready.exists() {
                    assert!(
                        Instant::now() < deadline,
                        "client buffered the response body"
                    );
                    thread::sleep(Duration::from_millis(10));
                }
                (&socket).write_all(b"hello").unwrap();
            }
            "POST /json " => {
                let mut body = vec![0; length];
                input.read_exact(&mut body).unwrap();
                assert!(json);
                assert_eq!(body, br#"{"value":30}"#);
                response(&socket, "422 Unprocessable Content", b"rejected");
            }
            _ => response(&socket, "200 OK", b"done"),
        }
    }
}

fn round_trip(native: bool) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("main.oxel"), SOURCE).unwrap();
    fs::write(
        root.join("http.oxel"),
        include_str!("../../../stdlib/net/http.oxel"),
    )
    .unwrap();
    fs::write(
        root.join("oxel.toml"),
        "[package]\nname = 'http-probe'\nframework = true\nsources = ['main.oxel', 'http.oxel']",
    )
    .unwrap();
    let exe = env!("CARGO_BIN_EXE_oxel");
    let mut client = if native {
        let result = Command::new(exe)
            .current_dir(root)
            .arg("publish")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        Command::new(root.join(String::from_utf8(result.stdout).unwrap().trim()))
    } else {
        let mut command = Command::new(exe);
        command.args(["run", "--"]);
        command
    };

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let ready = root.join("headers-ready");
    let server = thread::spawn(move || serve(listener, &ready));
    let result = client.current_dir(root).arg(url).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    server.join().unwrap();
}

#[test]
fn http_client_streams_and_supports_cancellation() {
    round_trip(false);
}

#[test]
#[ignore = "requires the .NET Native AOT linker toolchain"]
fn http_client_works_under_native_aot() {
    round_trip(true);
}
