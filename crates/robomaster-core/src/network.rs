use crate::battle::{MarkerId, Team};
use crate::protocol::RobotTelemetryReport;
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::Mutex;
use tokio::time::sleep;

pub const ROBOT_SDK_PORT: u16 = 40923;
pub const ROBOT_VIDEO_TCP_PORT: u16 = 40921;
pub const ROBOT_VIDEO_UDP_PORT: u16 = 10654;
pub const ROBOT_BROADCAST_PORT: u16 = 45678;

/// Commands for controlling the RoboMaster S1
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum RobotCommand {
    EnterSdk,
    EnableArmorHit,
    EnableVisionDetection,
    EnableVideoStream,
    DisableVideoStream,
    MoveChassis { x: f32, y: f32, z: f32 },
    MoveGimbal { pitch: f32, yaw: f32 },
    FireInfrared,
    Stop,
}

impl RobotCommand {
    pub fn to_sdk_string(&self) -> String {
        match self {
            RobotCommand::EnterSdk => "command;".to_string(),
            RobotCommand::EnableArmorHit => "armor event hit enable;".to_string(),
            RobotCommand::EnableVisionDetection => {
                "vision detection status enable; vision detection marker 1;".to_string()
            }
            RobotCommand::EnableVideoStream => "stream on; streamon;".to_string(),
            RobotCommand::DisableVideoStream => "stream off; streamoff;".to_string(),
            RobotCommand::MoveChassis { x, y, z } => {
                format!("chassis speed x {:.2} y {:.2} z {:.2};", x, y, z)
            }
            RobotCommand::MoveGimbal { pitch, yaw } => {
                format!("gimbal speed p {:.1} y {:.1};", pitch, yaw)
            }
            RobotCommand::FireInfrared => "blaster fire ir;".to_string(),
            RobotCommand::Stop => "chassis wheel w1 0 w2 0 w3 0 w4 0;".to_string(),
        }
    }
}

/// Shared real-time telemetry state updated by incoming S1 packets
#[derive(Debug, Clone)]
pub struct RobotTelemetryState {
    pub robot_id: u8,
    pub team: Team,
    pub hp: Arc<AtomicU16>,
    pub is_alive: Arc<AtomicBool>,
    pub current_marker: Arc<Mutex<Option<MarkerId>>>,
    pub last_marker_time: Arc<Mutex<Instant>>,
    pub last_hit_armor: Arc<Mutex<Option<u8>>>,
}

/// Client communicating 1:1 with an individual S1 robot via Wi-Fi UDP
pub struct RobotClient {
    pub robot_ip: String,
    pub robot_id: u8,
    pub team: Team,
    socket: Arc<UdpSocket>,
    pub state: RobotTelemetryState,
}

impl RobotClient {
    pub async fn connect(robot_ip: &str, robot_id: u8) -> Result<Self, String> {
        let team = if robot_id <= 4 { Team::Red } else { Team::Blue };

        let socket = UdpSocket::bind("0.0.0.0:0")
            .await
            .map_err(|e| format!("Failed to bind local UDP socket: {}", e))?;

        let target_addr: SocketAddr = format!("{}:{}", robot_ip, ROBOT_SDK_PORT)
            .parse()
            .map_err(|e| format!("Invalid robot IP address {}: {}", robot_ip, e))?;

        socket
            .connect(target_addr)
            .await
            .map_err(|e| format!("Failed to connect to robot {}: {}", target_addr, e))?;

        let socket_arc = Arc::new(socket);

        let state = RobotTelemetryState {
            robot_id,
            team,
            hp: Arc::new(AtomicU16::new(100)),
            is_alive: Arc::new(AtomicBool::new(true)),
            current_marker: Arc::new(Mutex::new(None)),
            last_marker_time: Arc::new(Mutex::new(Instant::now())),
            last_hit_armor: Arc::new(Mutex::new(None)),
        };

        let client = Self {
            robot_ip: robot_ip.to_string(),
            robot_id,
            team,
            socket: socket_arc.clone(),
            state: state.clone(),
        };

        // 1. Initial Handshake & Subscriptions
        client.send_command(RobotCommand::EnterSdk).await?;
        sleep(Duration::from_millis(100)).await;
        client.send_command(RobotCommand::EnableArmorHit).await?;
        sleep(Duration::from_millis(100)).await;
        client
            .send_command(RobotCommand::EnableVisionDetection)
            .await?;

        // 2. Spawn Asynchronous Packet Receiver Loop
        let rx_socket = socket_arc.clone();
        let rx_state = state.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            loop {
                match rx_socket.recv(&mut buf).await {
                    Ok(n) => {
                        let text = String::from_utf8_lossy(&buf[..n]);
                        Self::parse_incoming_packet(&text, &rx_state).await;
                    }
                    Err(e) => {
                        eprintln!("[Robot #{}] UDP Recv error: {}", rx_state.robot_id, e);
                        sleep(Duration::from_millis(50)).await;
                    }
                }
            }
        });

        // 3. Spawn Background Heartbeat Loop (keeps connection alive every 1.5s)
        let hb_socket = socket_arc.clone();
        tokio::spawn(async move {
            loop {
                sleep(Duration::from_millis(1500)).await;
                let _ = hb_socket.send(b"command;").await;
            }
        });

        // 4. Spawn Marker Timeout Watchdog (clears locked marker if sight lost for > 400ms)
        let watchdog_state = state.clone();
        tokio::spawn(async move {
            loop {
                sleep(Duration::from_millis(100)).await;
                let last = *watchdog_state.last_marker_time.lock().await;
                if last.elapsed() > Duration::from_millis(400) {
                    let mut cur = watchdog_state.current_marker.lock().await;
                    if cur.is_some() {
                        *cur = None;
                    }
                }
            }
        });

        println!(
            ">>> [RobotClient] Robot #{} ({:?}) connected to {}!",
            robot_id, team, robot_ip
        );
        Ok(client)
    }

    /// Parse unsolicited events sent by S1 (hit events, marker detections)
    async fn parse_incoming_packet(text: &str, state: &RobotTelemetryState) {
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed == "ok" {
                continue;
            }

            // A. Armor Hit Event: "armor event hit <armor_id> <hit_type>;"
            // armor_id: 1=front, 2=back, 3=left, 4=right. hit_type: 1=IR, 2=bead
            if trimmed.starts_with("armor event hit") {
                let parts: Vec<&str> = trimmed
                    .trim_end_matches(';')
                    .split_whitespace()
                    .collect();
                if parts.len() >= 4 {
                    if let Ok(armor_id) = parts[3].parse::<u8>() {
                        *state.last_hit_armor.lock().await = Some(armor_id);

                        // Deduct 20 HP per hit
                        let cur_hp = state.hp.load(Ordering::SeqCst);
                        let new_hp = cur_hp.saturating_sub(20);
                        state.hp.store(new_hp, Ordering::SeqCst);

                        if new_hp == 0 {
                            state.is_alive.store(false, Ordering::SeqCst);
                            println!("!!! [ALERT] Robot #{} DESTROYED (0 HP)!", state.robot_id);
                        } else {
                            println!(
                                ">>> [HIT DETECTED] Robot #{} Armor #{} hit! HP: {} -> {}",
                                state.robot_id, armor_id, cur_hp, new_hp
                            );
                        }
                    }
                }
            }

            // B. Vision Marker Event: "vision detection marker <count> ... <id>;"
            if trimmed.starts_with("vision detection marker") {
                let marker = Self::extract_marker_from_line(trimmed);
                if let Some(m) = marker {
                    *state.current_marker.lock().await = Some(m);
                    *state.last_marker_time.lock().await = Instant::now();
                }
            }
        }
    }

    fn extract_marker_from_line(line: &str) -> Option<MarkerId> {
        let upper = line.to_uppercase();
        // Check for official DJI marker identifiers (A, B, C, D or codes 10=A, 11=B, 12=C, 13=D)
        if upper.contains(" 10") || upper.contains(" A") || upper.contains(" 'A'") {
            Some(MarkerId::A)
        } else if upper.contains(" 11") || upper.contains(" B") || upper.contains(" 'B'") {
            Some(MarkerId::B)
        } else if upper.contains(" 12") || upper.contains(" C") || upper.contains(" 'C'") {
            Some(MarkerId::C)
        } else if upper.contains(" 13") || upper.contains(" D") || upper.contains(" 'D'") {
            Some(MarkerId::D)
        } else {
            None
        }
    }

    pub async fn send_command(&self, cmd: RobotCommand) -> Result<(), String> {
        let msg = cmd.to_sdk_string();
        self.socket
            .send(msg.as_bytes())
            .await
            .map_err(|e| format!("Failed to send command to robot: {}", e))?;
        Ok(())
    }

    pub async fn move_chassis(&self, x: f32, y: f32, z: f32) -> Result<(), String> {
        if !self.state.is_alive.load(Ordering::SeqCst) {
            return self.send_command(RobotCommand::Stop).await;
        }
        self.send_command(RobotCommand::MoveChassis { x, y, z })
            .await
    }

    pub async fn move_gimbal(&self, pitch: f32, yaw: f32) -> Result<(), String> {
        if !self.state.is_alive.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.send_command(RobotCommand::MoveGimbal { pitch, yaw })
            .await
    }

    pub async fn fire_ir(&self) -> Result<(), String> {
        if !self.state.is_alive.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.send_command(RobotCommand::FireInfrared).await
    }

    pub async fn get_telemetry_report(&self) -> RobotTelemetryReport {
        let hp = self.state.hp.load(Ordering::SeqCst);
        let is_alive = self.state.is_alive.load(Ordering::SeqCst);
        let current_marker = *self.state.current_marker.lock().await;
        let last_hit_armor = *self.state.last_hit_armor.lock().await;

        RobotTelemetryReport {
            robot_id: self.robot_id,
            team: self.team,
            hp,
            max_hp: 100,
            is_alive,
            current_marker,
            last_hit_armor,
        }
    }

    /// Activate low-latency H.264 video stream from RoboMaster S1
    pub async fn start_video_stream(&self) -> Result<(), String> {
        self.send_command(RobotCommand::EnableVideoStream).await
    }

    /// Deactivate video stream
    pub async fn stop_video_stream(&self) -> Result<(), String> {
        self.send_command(RobotCommand::DisableVideoStream).await
    }
}
