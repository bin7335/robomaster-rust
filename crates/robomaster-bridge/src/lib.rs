//! 기존 RoboMaster 앱이 로봇과 통신할 때 쓰는 `unitybridge.dll`을 Rust에서 불러 쓴다.
//!
//! 호출 형식·이벤트 번호·초기화 순서는 기존 앱의 `RobotService.dll`
//! (`DJI.Robot.Service.Internal.DJIUnityBridge`) 선언을 그대로 따랐다.
//!
//! 로봇 없이 실험해 확인한 것(2026-12-01):
//! - DLL은 Winsock을 스스로 켜지 않는다. 불러오기 전에 켜야 초기화가 된다([`UnityBridge::load`]가 한다).
//! - 초기화하면 DLL이 TCP 9999번 포트를 모든 네트워크에 열어 둔다. 처음 실행할 때 Windows
//!   방화벽이 물어볼 수 있다(허용 여부는 사용자가 정한다).
//! - 초기화 뒤 1초마다 영상 전송량(304)이 오고, 약 2초 뒤 PC의 Wi-Fi 이름(500의 0번)이 온다.
//! - 영상 시작(300)을 보내면 같은 번호로 응답이 온다. 로봇이 없으면 텍스처 정보(303)는 오지 않는다.
//!
//! - [`proto`]: 번호 체계와 순서. DLL 없이 시험할 수 있는 순수 로직.
//! - [`keys`]: 조종·상태 키 번호표.
//! - [`inbox`]: 받은 신호를 두는 칸(한도·최신 값 우선·영상 분리). 순수 로직.
//! - [`UnityBridge`]: DLL을 불러 실제로 호출하는 부분(Windows 전용).

pub mod inbox;
pub mod keys;
pub mod proto;

#[cfg(windows)]
mod ffi;

pub use inbox::{BridgeEvent, FrameInfo, FrameStats, Payload, QueueStats};

#[cfg(windows)]
pub use ffi::{BridgeError, BridgeOptions, BridgeStats, UnityBridge};
