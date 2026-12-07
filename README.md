# robomaster-rust

DJI RoboMaster S1을 위한 **가볍고 끊기지 않는 Rust 조작 앱**과 점령전(컨퀘스트) 심판 앱입니다.

기존 공식 앱(Unity)은 로봇과 연결해 오래 조작하거나 여러 대가 함께하는 점령전에서 조작감이 떨어지고 렉이 잦았습니다. 이 프로젝트는 같은 일을 훨씬 적은 자원으로 하도록 처음부터 다시 만든 것입니다.

![조종 앱: 카메라 영상 위에 HUD를 겹친 화면](docs/images/pilot-video.png)

> 실제 앱 화면입니다. 배경은 로봇 카메라 시점을 흉내 낸 AI 생성 사진으로, 가짜 카메라(`robomaster-fakecam --image`)가 H.264 영상으로 보내고 앱이 디코딩해 그 위에 HUD를 겹쳤습니다.

## 특징

- **카메라 화면 + 반투명 HUD**: 체력, 속도, 짐벌 각도, 남은 탄, 미니맵을 영상 위에 겹칩니다.
- **FPS식 조작**: WASD 이동, 마우스 조준(좌우 = 방향, 상하 = 짐벌), 좌클릭 발사. 섀시는 짐벌 방향을 자동으로 따라갑니다.
- **조종은 화면과 분리**: 50Hz 전용 스레드가 명령을 보내므로 창을 끌거나 화면이 멈춰도 조종 신호는 끊기지 않습니다. 입력이 0.25초 끊기면 로봇을 멈춥니다.
- **무선 전송 최소화**: 값이 바뀔 때만 보내고 생존 신호는 약 0.1초 간격. 공유기 한 대에 로봇 여러 대가 붙는 점령전을 기준으로 설계했습니다.
- **영상 밀림 따라잡기**: 영상이 밀려 오면 마지막 장만 그리고, 기준 화면(키프레임)까지 건너뜁니다. 밀린 장 수를 화면에 표시합니다.
- **가볍게**: 실행 파일 약 5MB, 720p 30fps 디코딩 시 PC 전체 CPU 약 6%, 메모리 약 110MB (i5-10210U 실측).

## 점령전 심판 앱

거점 A-D를 놓고 빨강·파랑 팀이 겨루는 점령전을 판정하고 점수판을 보여 줍니다.

| 경기 중 | 경기 끝 |
|---|---|
| ![경기 중 점수판](docs/images/referee-playing.png) | ![경기 결과 화면](docs/images/referee-result.png) |

- 로봇 소식은 UDP **47100** 포트로 받습니다(`RobotReport` JSON).
- 0.2초마다 판정, 거점 점령 ±100, 점수 = 100×처치 − 50×쓰러짐 + 2×유지 + 피해/10.
- 키: `Space` 시작·일시정지, `F2` 점수판만, `F11` 전체 화면.
- 로봇 없이 `--demo`로 대본 경기를 돌려 볼 수 있습니다.

## 구성

| 경로 | 설명 |
|---|---|
| `apps/robomaster-pilot` | 조종 앱 (egui). 영상 디코딩·HUD·조종 스레드 |
| `apps/robomaster-referee` | 점령전 심판 앱 |
| `apps/robomaster-fakecam` | 로봇 없이 영상 경로를 시험하는 가짜 카메라 (TCP 40921, 1280×720 30fps) |
| `apps/robomaster-battle` | 대전 콘솔 프로토타입 |
| `crates/robomaster-core` | 공통 로직: 로봇 연결 트레이트(`RobotLink`), H.264 스트림 분해, 점령전 규칙 |
| `crates/robomaster-bridge` | 공식 앱의 `unitybridge.dll`을 Rust에서 불러 쓰는 계층 (의존성 없음) |
| `crates/robomaster-ui` | 두 앱이 함께 쓰는 색·글꼴 |

## 빌드와 실행

Windows, Rust stable이 필요합니다.

```powershell
cargo build --release
```

```powershell
# 가상 로봇 + 가짜 카메라 영상으로 조종 앱 시험
target\release\robomaster-pilot.exe --video-test

# 정지 사진(1280×720 PPM)을 영상처럼 보내 화면 확인
targeteleaseobomaster-fakecam.exe --once --image photo.ppm
targeteleaseobomaster-pilot.exe --video 127.0.0.1:40921

# 실제 영상 주소 지정
target\release\robomaster-pilot.exe --video 192.168.2.1:40921

# 심판 앱 연습 경기
target\release\robomaster-referee.exe --demo
```

조종 앱에서 화면을 클릭하면 마우스가 고정되고, `Esc`로 풀립니다.

### 브리지 시험

`unitybridge.dll`은 이 저장소에 들어 있지 않습니다. 공식 RoboMaster 앱 설치 폴더(`RoboMaster_Data\Plugins`)에서 경로를 지정해 주세요.

```powershell
target\release\robomaster-bridge-probe.exe --dll <unitybridge.dll 경로> --seconds 10
```

## 진행 상황

- [x] 가상 로봇 + 카메라 시점 HUD
- [x] 앱 안 H.264 수신·디코딩, 영상 밀림 따라잡기
- [x] `unitybridge.dll` 불러오기·초기화·콜백 (로봇 없이 확인)
- [x] 조종 전용 스레드, 바뀔 때만 전송
- [x] 점령전 심판 앱
- [ ] 실제 로봇 연결·영상 확인 (통신 경로 결정: 평문 SDK vs `unitybridge.dll`)
- [ ] 심판 → 로봇 신호 (시작·정지·체력 초기화), 조종 앱의 심판 보고

## 참고

- 이 프로젝트는 DJI와 관련이 없는 비공식 프로젝트입니다.
- `unitybridge.dll` 경로는 Go 프로젝트 [brunoga/robomaster](https://github.com/brunoga/robomaster)의 순정 S1 사례를 참고했습니다.

## 라이선스

[MIT](LICENSE)
