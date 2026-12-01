use robomaster_core::battle::{MarkerId, Team};
use robomaster_core::network::RobotClient;
use robomaster_core::protocol::{RobotReport, REFEREE_PORT};
use robomaster_core::qr::{build_dji_qr_string, render_terminal_qr};
use robomaster_core::video::{spawn_fpv_viewer, FpvViewerProcess};
use std::env;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::UdpSocket;
use tokio::sync::Mutex;
use tokio::time::sleep;

#[tokio::main]
async fn main() {
    println!("============================================================");
    println!(" [RoboMaster Battle Client] - Ultra-Low Latency Rust Node");
    println!("============================================================");

    let args: Vec<String> = env::args().collect();

    // Check if user requested QR generation: cargo run --bin robomaster-battle -- qr <SSID> <PASSWORD>
    if args.len() >= 4 && args[1] == "qr" {
        let ssid = &args[2];
        let pwd = &args[3];
        println!("\n>>> [DJI QR Generator] Generating Wi-Fi Pairing Code for S1...");
        println!("    Target SSID: {}", ssid);
        println!("    Target PWD:  {}", pwd);
        let payload = build_dji_qr_string(ssid, pwd, "", "KR");
        if let Ok(ascii) = render_terminal_qr(&payload) {
            println!("--- [SCAN WITH S1 CAMERA] ---");
            println!("{}", ascii);
            println!("-----------------------------");
        }
        return;
    }

    // Default parameters: ID, Robot IP, Referee IP, Optional Video flag
    // Usage: cargo run --bin robomaster-battle -- <ID: 1-8> [ROBOT_IP|sim] [REFEREE_IP] [--video]
    let enable_video_auto = args.iter().any(|a| a == "--video" || a == "-v");
    let non_flag_args: Vec<&str> = args
        .iter()
        .skip(1)
        .filter(|a| !a.starts_with('-'))
        .map(|s| s.as_str())
        .collect();

    // 번호를 잘못 넣으면 말없이 1번이 되지 않게, 알리고 끝낸다.
    let robot_id: u8 = match non_flag_args.first().map(|s| s.parse()) {
        None => 1,
        Some(Ok(id)) => id,
        Some(Err(_)) => {
            eprintln!("로봇 번호는 1-8 사이 숫자여야 합니다(1-4 빨강, 5-8 파랑).");
            return;
        }
    };
    let robot_ip = non_flag_args.get(1).copied().unwrap_or("sim");
    let referee_ip = non_flag_args.get(2).copied().unwrap_or("127.0.0.1");

    let Some(team) = Team::of_robot(robot_id) else {
        eprintln!("로봇 번호는 1-8이어야 합니다(1-4 빨강, 5-8 파랑): {robot_id}");
        return;
    };

    println!(">>> Configuration:");
    println!("    * Unit:    Robot #{} ({:?} Team)", robot_id, team);
    println!(
        "    * Hardware: {}",
        if robot_ip == "sim" {
            "SIMULATED S1 ENGINE"
        } else {
            robot_ip
        }
    );
    println!("    * Referee:  {}:{} (UDP, 바뀔 때 + 1초에 한 번)", referee_ip, REFEREE_PORT);
    println!("    * FPV Video: {}", if enable_video_auto { "Auto-Start Active" } else { "Standby (Type 'video' to start)" });

    // Internal telemetry state
    let hp = Arc::new(AtomicU16::new(100));
    let is_alive = Arc::new(AtomicBool::new(true));
    let current_marker = Arc::new(Mutex::new(None));

    // Connect to real hardware if IP specified
    let maybe_client = if robot_ip != "sim" {
        println!("\n>>> Connecting to physical S1 at {}:40923...", robot_ip);
        match RobotClient::connect(robot_ip, robot_id).await {
            Ok(c) => {
                println!(">>> S1 Connected! Subscribed to IR Armor & Vision DSP.");
                Some(Arc::new(c))
            }
            Err(e) => {
                eprintln!("!!! Warning: Failed to connect to S1 ({}), falling back to Sim.", e);
                None
            }
        }
    } else {
        println!("\n>>> Running in SIMULATION MODE for battle arena testing.");
        None
    };

    // FPV Video viewer handle
    let mut fpv_viewer: Option<FpvViewerProcess> = None;

    if enable_video_auto {
        if let Some(ref client) = maybe_client {
            let _ = client.start_video_stream().await;
        }
        match spawn_fpv_viewer(robot_ip, robot_id, robot_ip == "sim") {
            Ok(v) => fpv_viewer = Some(v),
            Err(e) => eprintln!("!!! [FPV WARNING] Failed to start FPV viewer: {}", e),
        }
    }

    // 심판에게 보내는 보고. 같은 공유기를 여러 대가 쓰므로 값이 바뀔 때와 1초에 한 번만 보낸다.
    let tx_socket = UdpSocket::bind("0.0.0.0:0")
        .await
        .expect("Failed to bind UDP sender");
    let referee_addr = format!("{}:{}", referee_ip, REFEREE_PORT);

    let rep_hp = hp.clone();
    let rep_alive = is_alive.clone();
    let rep_marker = current_marker.clone();
    let rep_client = maybe_client.clone();

    tokio::spawn(async move {
        let mut last_sent: Option<(RobotReport, std::time::Instant)> = None;
        // 바뀐 값은 한 번 잃어버려도 되게 다음 차례에 한 번 더 보낸다.
        let mut repeat_due = false;
        loop {
            sleep(Duration::from_millis(50)).await;

            let report = if let Some(ref client) = rep_client {
                client.get_telemetry_report().await
            } else {
                let alive = rep_alive.load(Ordering::SeqCst);
                RobotReport {
                    robot_id,
                    hp: if alive { rep_hp.load(Ordering::SeqCst) } else { 0 },
                    max_hp: 100,
                    marker: *rep_marker.lock().await,
                    kills: 0,
                    damage_dealt: 0,
                }
            };

            let changed = last_sent.is_none_or(|(sent, _)| sent != report);
            let keepalive = last_sent.is_some_and(|(_, at)| at.elapsed() >= Duration::from_secs(1));
            if !(changed || repeat_due || keepalive) {
                continue;
            }
            repeat_due = changed;
            if let Ok(bytes) = serde_json::to_vec(&report) {
                let _ = tx_socket.send_to(&bytes, &referee_addr).await;
            }
            last_sent = Some((report, std::time::Instant::now()));
        }
    });

    println!("\n============================================================");
    println!(" [TACTICAL CONTROLLER CONSOLE (KEYBOARD ONLY)]");
    println!(" Commands:");
    println!("   w / s / a / d   : Move Chassis (Forward / Backward / Left / Right)");
    println!("   q / e           : Turn Chassis (Left / Right)");
    println!("   x               : Stop Chassis");
    println!("   fire (or space) : Fire Blaster IR Beam");
    println!("   lock a/b/c/d    : Lock Aim onto Vision Marker A, B, C, or D (or 1/2/3/4)");
    println!("   unlock          : Clear Aim (Free Patrol)");
    println!("   video (or v)    : Open / Toggle Ultra-Low Latency FPV Stream (ffplay)");
    println!("   hit             : Simulate receiving Armor IR Hit (-20 HP)");
    println!("   repair          : Restore HP to 100");
    println!("   status          : Print Current Telemetry");
    println!("   exit            : Quit");
    println!("============================================================\n");

    let mut lines = BufReader::new(tokio::io::stdin()).lines();

    while let Ok(Some(line)) = lines.next_line().await {
        let input = line.trim().to_lowercase();
        if input.is_empty() {
            continue;
        }

        match input.as_str() {
            "w" => {
                if let Some(ref c) = maybe_client {
                    let _ = c.move_chassis(0.8, 0.0, 0.0).await;
                }
                println!(">> [CHASSIS] Forward (vx=0.8)");
            }
            "s" => {
                if let Some(ref c) = maybe_client {
                    let _ = c.move_chassis(-0.8, 0.0, 0.0).await;
                }
                println!(">> [CHASSIS] Backward (vx=-0.8)");
            }
            "a" => {
                if let Some(ref c) = maybe_client {
                    let _ = c.move_chassis(0.0, -0.8, 0.0).await;
                }
                println!(">> [CHASSIS] Strafe Left (vy=-0.8)");
            }
            "d" => {
                if let Some(ref c) = maybe_client {
                    let _ = c.move_chassis(0.0, 0.8, 0.0).await;
                }
                println!(">> [CHASSIS] Strafe Right (vy=0.8)");
            }
            "q" => {
                if let Some(ref c) = maybe_client {
                    let _ = c.move_chassis(0.0, 0.0, -90.0).await;
                }
                println!(">> [CHASSIS] Rotate Left (wz=-90)");
            }
            "e" => {
                if let Some(ref c) = maybe_client {
                    let _ = c.move_chassis(0.0, 0.0, 90.0).await;
                }
                println!(">> [CHASSIS] Rotate Right (wz=+90)");
            }
            "x" | "stop" => {
                if let Some(ref c) = maybe_client {
                    let _ = c.move_chassis(0.0, 0.0, 0.0).await;
                }
                println!(">> [CHASSIS] Stopped");
            }
            "fire" | " " => {
                if let Some(ref c) = maybe_client {
                    let _ = c.fire_ir().await;
                }
                println!(">> [BLASTER] IR Beam Fired! (Pew!)");
            }
            "lock a" | "1" => {
                *current_marker.lock().await = Some(MarkerId::A);
                println!(">> [AIM] Locked onto Base A! (Conquest Pressure active)");
            }
            "lock b" | "2" => {
                *current_marker.lock().await = Some(MarkerId::B);
                println!(">> [AIM] Locked onto Base B! (Conquest Pressure active)");
            }
            "lock c" | "3" => {
                *current_marker.lock().await = Some(MarkerId::C);
                println!(">> [AIM] Locked onto Base C! (Conquest Pressure active)");
            }
            "lock d" | "4" => {
                *current_marker.lock().await = Some(MarkerId::D);
                println!(">> [AIM] Locked onto Base D! (Conquest Pressure active)");
            }
            "unlock" | "0" => {
                *current_marker.lock().await = None;
                println!(">> [AIM] Lock Cleared (Free Patrol)");
            }
            "video" | "v" => {
                if fpv_viewer.is_some() {
                    println!(">> [FPV] Closing active FPV viewer...");
                    fpv_viewer = None;
                    if let Some(ref c) = maybe_client {
                        let _ = c.stop_video_stream().await;
                    }
                } else {
                    println!(">> [FPV] Initializing ultra-low latency FPV video stream...");
                    if let Some(ref c) = maybe_client {
                        let _ = c.start_video_stream().await;
                    }
                    match spawn_fpv_viewer(robot_ip, robot_id, robot_ip == "sim") {
                        Ok(v) => fpv_viewer = Some(v),
                        Err(e) => eprintln!(">> [FPV ERROR] {}", e),
                    }
                }
            }
            "hit" => {
                let cur = hp.load(Ordering::SeqCst);
                let next = cur.saturating_sub(20);
                hp.store(next, Ordering::SeqCst);
                if next == 0 {
                    is_alive.store(false, Ordering::SeqCst);
                    println!(">> [DAMAGE] Robot #{} DESTROYED (0 HP)!", robot_id);
                } else {
                    println!(">> [DAMAGE] Armor hit! HP: {} -> {}", cur, next);
                }
            }
            "repair" => {
                hp.store(100, Ordering::SeqCst);
                is_alive.store(true, Ordering::SeqCst);
                println!(">> [REPAIR] Robot #{} restored to 100 HP!", robot_id);
            }
            "status" => {
                let cur_hp = hp.load(Ordering::SeqCst);
                let alive = is_alive.load(Ordering::SeqCst);
                let marker = *current_marker.lock().await;
                println!(
                    ">> [STATUS] Robot #{} | Team: {:?} | HP: {}/100 | Alive: {} | Lock: {:?} | FPV: {}",
                    robot_id,
                    team,
                    cur_hp,
                    alive,
                    marker,
                    if fpv_viewer.is_some() { "ACTIVE" } else { "OFF" }
                );
            }
            "exit" | "quit" => {
                if let Some(mut v) = fpv_viewer.take() {
                    v.close();
                }
                if let Some(ref c) = maybe_client {
                    let _ = c.stop_video_stream().await;
                }
                println!(">> Exiting battle client. Goodbye!");
                break;
            }
            _ => {
                println!("Unknown command: '{}'. Type 'w', 's', 'a', 'd', 'fire', 'lock a', 'video', 'hit', etc.", input);
            }
        }
    }
}
