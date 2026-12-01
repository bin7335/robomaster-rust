use robomaster_core::battle::{ArenaState, GameStatus, MarkerId};
use robomaster_core::protocol::RobotTelemetryReport;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::Mutex;
use tokio::time::{sleep, Duration};

const DASHBOARD_HTML: &str = r#"<!DOCTYPE html>
<html lang="ko">
<head>
<meta charset="UTF-8">
<meta name="viewport" content="width=device-width, initial-scale=1.0">
<title>ROBOMASTER S1 CONQUEST 4v4 - OVERWATCH HUD</title>
<link rel="preconnect" href="https://fonts.googleapis.com">
<link rel="preconnect" href="https://fonts.gstatic.com" crossorigin>
<link href="https://fonts.googleapis.com/css2?family=Oswald:ital,wght@0,600;0,700;1,600;1,700&family=Teko:wght@600;700&display=swap" rel="stylesheet">
<style>
  :root {
    --ow-blue: #007ae6;
    --ow-blue-dark: #005bb3;
    --ow-blue-glow: rgba(0, 122, 230, 0.4);

    --ow-red: #e6203a;
    --ow-red-dark: #b8142a;
    --ow-red-glow: rgba(230, 32, 58, 0.4);

    --ow-yellow: #ffb800;
    --ow-gold: #ffea00;
    --ow-text-white: #ffffff;
    --font-ow: 'Oswald', -apple-system, sans-serif;
    --font-num: 'Teko', 'Oswald', sans-serif;
  }

  * { box-sizing: border-box; margin: 0; padding: 0; user-select: none; }

  body {
    width: 100vw;
    height: 100vh;
    overflow: hidden;
    /* Overwatch 2 TAB Screen Deep Prism Vignette */
    background: radial-gradient(circle at 50% 40%, #15223a 0%, #0a111f 65%, #050811 100%);
    color: var(--ow-text-white);
    font-family: var(--font-ow);
    font-style: italic;
    text-transform: uppercase;
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    padding: 12px 30px;
  }

  /* ========================================================
     1. TOP SECTION: OVERWATCH PUSH / OBJECTIVE HUD (IMAGE 1)
     ======================================================== */
  .ow-objective-header {
    display: flex;
    flex-direction: column;
    align-items: center;
    position: relative;
    width: 100%;
    margin-bottom: 8px;
  }

  /* TOP MATCH STATUS & TIMER (OVERTIME / LIVE) */
  .match-title-row {
    display: flex;
    align-items: center;
    gap: 16px;
    margin-bottom: 4px;
    position: relative;
  }
  .stage-badge {
    font-size: 32px;
    font-weight: 700;
    letter-spacing: 2px;
    color: #fff;
    text-shadow: 0 2px 8px rgba(0,0,0,0.8);
    position: relative;
    padding-bottom: 6px;
  }
  .stage-badge.overtime {
    color: #fffae6;
  }
  .stage-badge::after {
    content: '';
    position: absolute;
    bottom: 0;
    left: 0;
    right: 0;
    height: 4px;
    background: linear-gradient(90deg, #ff9900, #ffea00, #ff9900);
    box-shadow: 0 0 10px #ffcc00;
    border-radius: 2px;
  }

  .chrono-badge {
    font-family: var(--font-num);
    font-size: 38px;
    font-weight: 700;
    line-height: 1;
    background: rgba(0, 0, 0, 0.65);
    border: 2px solid #ffcc00;
    padding: 2px 14px;
    border-radius: 4px;
    font-variant-numeric: tabular-nums;
    color: #fff;
    box-shadow: 0 0 12px rgba(255, 204, 0, 0.3);
  }

  /* REFEREE CONTROLS (TOP RIGHT) */
  .ow-ref-controls {
    position: absolute;
    right: 0;
    top: 4px;
    display: flex;
    gap: 8px;
  }
  .ow-btn {
    background: rgba(255, 255, 255, 0.12);
    border: 1px solid rgba(255, 255, 255, 0.3);
    color: #fff;
    font-family: var(--font-ow);
    font-style: italic;
    font-size: 13px;
    font-weight: 700;
    padding: 6px 14px;
    border-radius: 4px;
    cursor: pointer;
    backdrop-filter: blur(4px);
    transition: 0.15s all;
  }
  .ow-btn:hover {
    background: #fff;
    color: #000;
    box-shadow: 0 0 10px rgba(255, 255, 255, 0.6);
  }
  .ow-btn.btn-active {
    background: #28a745;
    border-color: #5cd677;
    color: #fff;
  }

  /* 4 CONQUEST PUSH RAILS (A, B, C, D) - EXACTLY LIKE IMAGE 1 */
  .conquest-rails-wrap {
    display: grid;
    grid-template-columns: repeat(4, 1fr);
    gap: 16px;
    width: 100%;
    max-width: 1300px;
  }

  .rail-card {
    background: rgba(8, 14, 25, 0.7);
    border: 1px solid rgba(255, 255, 255, 0.15);
    border-radius: 6px;
    padding: 8px 12px;
    display: flex;
    flex-direction: column;
    align-items: center;
    position: relative;
    box-shadow: 0 4px 12px rgba(0,0,0,0.5);
  }

  .rail-top-stats {
    display: flex;
    justify-content: space-between;
    width: 100%;
    font-size: 13px;
    font-weight: 700;
    margin-bottom: 4px;
  }
  .stat-blue-side { color: #66b3ff; }
  .stat-red-side { color: #ff6680; }

  /* THE OW2 PUSH RAIL TRACK */
  .rail-track-line {
    width: 100%;
    height: 8px;
    background: #1c2430;
    border-radius: 4px;
    position: relative;
    margin: 8px 0;
    overflow: visible;
  }
  .rail-center-tick {
    position: absolute;
    left: 50%;
    top: -2px;
    bottom: -2px;
    width: 2px;
    background: rgba(255, 255, 255, 0.6);
    z-index: 4;
    transform: translateX(-50%);
  }
  .rail-fill-blue {
    position: absolute;
    right: 50%;
    top: 0;
    bottom: 0;
    background: var(--ow-blue);
    border-radius: 4px 0 0 4px;
    transition: width 0.15s ease-out;
  }
  .rail-fill-red {
    position: absolute;
    left: 50%;
    top: 0;
    bottom: 0;
    background: var(--ow-red);
    border-radius: 0 4px 4px 0;
    transition: width 0.15s ease-out;
  }
  .rail-center-marker {
    position: absolute;
    left: 50%;
    top: -4px;
    width: 16px;
    height: 16px;
    background: #fff;
    border: 2px solid #000;
    transform: translateX(-50%) rotate(45deg);
    z-index: 5;
    box-shadow: 0 0 6px rgba(255,255,255,0.8);
    transition: left 0.15s ease-out;
  }

  /* BASE PRESENCE CIRCLES & CONTESTED BADGE (IMAGE 1) */
  .rail-presence-row {
    display: flex;
    justify-content: space-between;
    align-items: center;
    width: 100%;
    margin-top: 2px;
  }
  .aim-circle {
    width: 22px;
    height: 22px;
    border-radius: 50%;
    display: flex;
    align-items: center;
    justify-content: center;
    font-size: 12px;
    font-weight: 800;
    color: #fff;
    border: 2px solid #fff;
  }
  .aim-circle.blue { background: var(--ow-blue); box-shadow: 0 0 6px var(--ow-blue-glow); }
  .aim-circle.red { background: var(--ow-red); box-shadow: 0 0 6px var(--ow-red-glow); }

  .base-glyph-pill {
    font-size: 14px;
    font-weight: 800;
    color: #ffea00;
    letter-spacing: 1px;
  }

  /* OW2 CONTESTED BADGE: Exact replica of Image 1 */
  .contested-pill {
    background: #ffffff;
    color: #111;
    font-size: 11px;
    font-weight: 800;
    letter-spacing: 1px;
    padding: 2px 8px;
    border-radius: 4px;
    box-shadow: 0 0 10px rgba(255, 255, 255, 0.8);
    display: none;
    animation: flashContested 0.8s infinite alternate;
  }
  .contested-pill.show {
    display: inline-block;
  }
  @keyframes flashContested {
    from { opacity: 0.85; transform: scale(0.96); }
    to { opacity: 1; transform: scale(1.04); }
  }


  /* ========================================================
     2. MAIN SCOREBOARD: OVERWATCH 2 TAB SCREEN (IMAGE 2)
     ======================================================== */
  .ow-scoreboard-container {
    width: 100%;
    max-width: 1280px;
    margin: 0 auto;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  /* TABLE ROW STRUCTURE */
  .ow-table-block {
    width: 100%;
    border-radius: 6px;
    overflow: hidden;
    box-shadow: 0 8px 24px rgba(0,0,0,0.6);
  }

  /* OW2 HEADER ROW (WHITE BACKGROUND) */
  .ow-table-header {
    background: #ffffff;
    color: #0b1526;
    display: grid;
    grid-template-columns: 80px 240px 180px 1fr 140px 100px;
    padding: 8px 18px;
    font-size: 14px;
    font-weight: 800;
    letter-spacing: 1px;
    align-items: center;
  }
  .header-stat-col {
    text-align: center;
  }

  /* TEAM DATA ROW */
  .ow-player-row {
    display: grid;
    grid-template-columns: 80px 240px 180px 1fr 140px 100px;
    padding: 10px 18px;
    align-items: center;
    border-bottom: 2px solid rgba(0,0,0,0.15);
    transition: filter 0.15s;
  }
  .ow-player-row:last-child {
    border-bottom: none;
  }

  /* BLUE TEAM ROWS (IMAGE 2 SOLID BLUE) */
  .blue-block .ow-player-row {
    background: var(--ow-blue);
  }
  .blue-block .ow-player-row:nth-child(even) {
    background: #0070d6;
  }

  /* RED TEAM ROWS (IMAGE 2 SOLID RED) */
  .red-block .ow-player-row {
    background: var(--ow-red);
  }
  .red-block .ow-player-row:nth-child(even) {
    background: #d61830;
  }

  /* HERO / ROBOT ROLE & ICON */
  .role-icon-box {
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .s1-shield-icon {
    width: 28px;
    height: 32px;
    background: rgba(255,255,255,0.25);
    clip-path: polygon(0 0, 100% 0, 100% 70%, 50% 100%, 0 70%);
    display: flex;
    align-items: center;
    justify-content: center;
    font-size: 14px;
    font-weight: 800;
    color: #fff;
    border: 1px solid rgba(255,255,255,0.4);
  }

  /* PLAYER / ROBOT NAME & BADGE */
  .pilot-name-cell {
    display: flex;
    align-items: center;
    gap: 12px;
  }
  .s1-chassis-avatar {
    width: 36px;
    height: 36px;
    background: rgba(0,0,0,0.3);
    border: 2px solid rgba(255,255,255,0.6);
    border-radius: 4px;
    display: flex;
    align-items: center;
    justify-content: center;
    font-size: 16px;
    font-weight: 800;
    color: #fff;
  }
  .pilot-text-wrap {
    display: flex;
    flex-direction: column;
  }
  .pilot-handle {
    font-size: 20px;
    font-weight: 700;
    letter-spacing: 0.5px;
    line-height: 1;
    color: #fff;
    text-shadow: 0 1px 3px rgba(0,0,0,0.5);
  }
  .pilot-rank-sub {
    font-size: 11px;
    color: rgba(255,255,255,0.75);
    font-weight: 600;
    margin-top: 2px;
  }

  /* LOCK TARGET BADGE */
  .target-badge-cell {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .ow-target-tag {
    background: rgba(0,0,0,0.4);
    border: 1px solid rgba(255,255,255,0.3);
    padding: 3px 10px;
    border-radius: 4px;
    font-size: 13px;
    font-weight: 700;
    color: #fff;
  }
  .ow-target-tag.locking {
    background: #ffea00;
    color: #000;
    border-color: #fff;
    box-shadow: 0 0 8px rgba(255,234,0,0.6);
  }

  /* HP BAR CELL */
  .hp-cell-wrap {
    padding: 0 16px;
  }
  .hp-numbers-row {
    display: flex;
    justify-content: space-between;
    font-size: 12px;
    font-weight: 700;
    margin-bottom: 3px;
  }
  .ow-hp-track {
    height: 12px;
    background: rgba(0,0,0,0.4);
    border: 1px solid rgba(255,255,255,0.4);
    border-radius: 2px;
    overflow: hidden;
  }
  .ow-hp-bar {
    height: 100%;
    background: #ffffff;
    box-shadow: 0 0 8px rgba(255,255,255,0.8);
    transition: width 0.15s ease-out;
  }

  /* STATUS & SCORE */
  .status-cell {
    text-align: center;
    font-size: 14px;
    font-weight: 700;
  }
  .score-cell {
    font-family: var(--font-num);
    text-align: center;
    font-size: 26px;
    font-weight: 700;
    line-height: 1;
    font-variant-numeric: tabular-nums;
  }

  /* CENTER SLANTED VS BAR (EXACTLY LIKE IMAGE 2) */
  .ow-vs-divider {
    display: flex;
    align-items: center;
    justify-content: center;
    position: relative;
    margin: 4px 0;
  }
  .vs-line-left, .vs-line-right {
    flex: 1;
    height: 2px;
    background: linear-gradient(90deg, transparent, rgba(255,255,255,0.4));
  }
  .vs-line-right {
    background: linear-gradient(90deg, rgba(255,255,255,0.4), transparent);
  }
  .vs-center-symbol {
    font-family: var(--font-ow);
    font-size: 34px;
    font-weight: 800;
    font-style: italic;
    color: #fff;
    padding: 0 20px;
    letter-spacing: 2px;
    text-shadow: 0 0 12px rgba(255,255,255,0.6);
  }
  .vs-scores-pill {
    position: absolute;
    display: flex;
    gap: 20px;
    align-items: center;
  }
  .team-pts-badge {
    font-family: var(--font-num);
    font-size: 28px;
    font-weight: 700;
    padding: 2px 14px;
    border-radius: 4px;
    line-height: 1;
    box-shadow: 0 4px 10px rgba(0,0,0,0.5);
  }
  .team-pts-badge.blue { background: var(--ow-blue); border: 2px solid #fff; }
  .team-pts-badge.red { background: var(--ow-red); border: 2px solid #fff; }

  /* ========================================================
     3. BOTTOM FOOTER BAR
     ======================================================== */
  footer.ow-footer {
    display: flex;
    justify-content: space-between;
    align-items: center;
    font-size: 13px;
    font-weight: 600;
    color: rgba(255,255,255,0.6);
    letter-spacing: 1px;
    padding-top: 6px;
    border-top: 1px solid rgba(255,255,255,0.1);
  }
</style>
</head>
<body>

  <!-- 1. TOP SECTION: OVERWATCH PUSH HUD (IMAGE 1) -->
  <header class="ow-objective-header">
    <div class="match-title-row">
      <div class="stage-badge" id="match-stage-title">CONQUEST 4v4</div>
      <div class="chrono-badge" id="match-timer">03:00</div>
    </div>

    <!-- REFEREE CONTROLS (TOP RIGHT) -->
    <div class="ow-ref-controls">
      <button class="ow-btn btn-active" onclick="sendAction('start')">시작 [Space]</button>
      <button class="ow-btn" onclick="sendAction('pause')">정지</button>
      <button class="ow-btn" onclick="sendAction('reset')">리셋 [R]</button>
      <button class="ow-btn" onclick="toggleFullscreen()">전체화면 [F]</button>
    </div>

    <!-- 4 BASES PUSH TRACK RAILS (A, B, C, D) -->
    <div class="conquest-rails-wrap" id="rails-container">
      <!-- Injected via JavaScript -->
    </div>
  </header>

  <!-- 2. MAIN CENTER: OVERWATCH 2 TAB SCOREBOARD (IMAGE 2) -->
  <main class="ow-scoreboard-container">
    <!-- BLUE TEAM BLOCK (IMAGE 2 TOP HALF) -->
    <section class="ow-table-block blue-block">
      <div class="ow-table-header">
        <div class="header-stat-col">ROLE</div>
        <div>PILOT / UNIT</div>
        <div>TARGET LOCK</div>
        <div class="header-stat-col">HULL INTEGRITY (HP)</div>
        <div class="header-stat-col">STATUS</div>
        <div class="header-stat-col">SCORE</div>
      </div>
      <div id="blue-rows-container">
        <!-- Injected via JS -->
      </div>
    </section>

    <!-- CENTER VS DIVIDER (IMAGE 2 CENTER) -->
    <div class="ow-vs-divider">
      <div class="vs-line-left"></div>
      <div class="vs-center-symbol">VS</div>
      <div class="vs-line-right"></div>
      <div class="vs-scores-pill">
        <div class="team-pts-badge blue" id="blue-pts-display">BLUE: 0 PT (0 거점)</div>
        <div class="team-pts-badge red" id="red-pts-display">RED: 0 PT (0 거점)</div>
      </div>
    </div>

    <!-- RED TEAM BLOCK (IMAGE 2 BOTTOM HALF) -->
    <section class="ow-table-block red-block">
      <div id="red-rows-container">
        <!-- Injected via JS -->
      </div>
    </section>
  </main>

  <!-- 3. BOTTOM FOOTER -->
  <footer class="ow-footer">
    <div>
      <span>ROBOMASTER S1 4v4 TOURNAMENT REFEREE HUD</span>
      <span style="margin-left: 14px; color: #ffea00;">● 거점 1개당 초당 1.0점 누적 (경합 시 점수 동결)</span>
    </div>
    <div>
      <span>단축키: [Space] 시작/일시정지 | [R] 경기 초기화 | [F] 전체화면</span>
    </div>
  </footer>

<script>
let lastState = null;

// Built-in Web Audio Sound FX for OW2 atmosphere
let audioCtx = null;
function playSound(type) {
  try {
    if (!audioCtx) audioCtx = new (window.AudioContext || window.webkitAudioContext)();
    if (type === 'start') {
      // Fanfare
      const osc = audioCtx.createOscillator();
      const gain = audioCtx.createGain();
      osc.type = 'triangle';
      osc.frequency.setValueAtTime(523.25, audioCtx.currentTime); // C5
      osc.frequency.setValueAtTime(659.25, audioCtx.currentTime + 0.15); // E5
      osc.frequency.setValueAtTime(783.99, audioCtx.currentTime + 0.3); // G5
      gain.gain.setValueAtTime(0.15, audioCtx.currentTime);
      gain.gain.exponentialRampToValueAtTime(0.001, audioCtx.currentTime + 0.6);
      osc.connect(gain);
      gain.connect(audioCtx.destination);
      osc.start();
      osc.stop(audioCtx.currentTime + 0.6);
    } else if (type === 'contested') {
      // Quick alert
      const osc = audioCtx.createOscillator();
      const gain = audioCtx.createGain();
      osc.type = 'sine';
      osc.frequency.setValueAtTime(880, audioCtx.currentTime);
      gain.gain.setValueAtTime(0.08, audioCtx.currentTime);
      gain.gain.exponentialRampToValueAtTime(0.001, audioCtx.currentTime + 0.2);
      osc.connect(gain);
      gain.connect(audioCtx.destination);
      osc.start();
      osc.stop(audioCtx.currentTime + 0.2);
    }
  } catch(e) {}
}

async function updateUI() {
  try {
    const res = await fetch('/api/state');
    const state = await res.json();
    lastState = state;

    // Timer & Match Stage
    const mins = Math.floor(state.time_remaining_secs / 60).toString().padStart(2, '0');
    const secs = (state.time_remaining_secs % 60).toString().padStart(2, '0');
    document.getElementById('match-timer').innerText = `${mins}:${secs}`;

    const stageEl = document.getElementById('match-stage-title');
    if (state.status === 'Running') {
      if (state.time_remaining_secs <= 30) {
        stageEl.innerText = 'OVERTIME';
        stageEl.className = 'stage-badge overtime';
      } else {
        stageEl.innerText = 'MATCH LIVE';
        stageEl.className = 'stage-badge';
      }
    } else if (state.status === 'Finished') {
      stageEl.innerText = 'MATCH COMPLETE';
      stageEl.className = 'stage-badge';
    } else {
      stageEl.innerText = 'WAITING FOR START';
      stageEl.className = 'stage-badge';
    }

    // Scores
    let redBases = 0, blueBases = 0;
    state.bases.forEach(b => {
      if (b.owner === 'Red') redBases++;
      if (b.owner === 'Blue') blueBases++;
    });
    document.getElementById('blue-pts-display').innerText = `BLUE: ${state.blue_score} PT (${blueBases} 거점 점령)`;
    document.getElementById('red-pts-display').innerText = `RED: ${state.red_score} PT (${redBases} 거점 점령)`;

    // 1. RENDER 4 BASES PUSH TRACKS (IMAGE 1)
    let railsHtml = '';
    state.bases.forEach(b => {
      // Progress: -100 (Blue, Left) to +100 (Red, Right)
      const blueWidth = b.progress < 0 ? Math.min(50, Math.abs(b.progress) / 2) : 0;
      const redWidth = b.progress > 0 ? Math.min(50, b.progress / 2) : 0;

      // Center marker position: 0% = 50% left, -100% = 0% left, +100% = 100% left
      const markerLeft = Math.max(0, Math.min(100, 50 + (b.progress / 2)));

      let ownerText = 'NEUTRAL';
      if (b.owner === 'Red') ownerText = 'RED SECURED';
      if (b.owner === 'Blue') ownerText = 'BLUE SECURED';
      if (b.is_contested) ownerText = 'CONTESTED';

      railsHtml += `
        <div class="rail-card">
          <div class="rail-top-stats">
            <span class="stat-blue-side">${b.progress < 0 ? Math.abs(b.progress).toFixed(0) + '%' : '0.0%'}</span>
            <span class="base-glyph-pill">BASE ${b.id} (${ownerText})</span>
            <span class="stat-red-side">${b.progress > 0 ? b.progress.toFixed(0) + '%' : '0.0%'}</span>
          </div>

          <div class="rail-track-line">
            <div class="rail-center-tick"></div>
            <div class="rail-fill-blue" style="width: ${blueWidth}%"></div>
            <div class="rail-fill-red" style="width: ${redWidth}%"></div>
            <div class="rail-center-marker" style="left: ${markerLeft}%;"></div>
          </div>

          <div class="rail-presence-row">
            <div class="aim-circle blue">${b.blue_count}</div>
            <div class="contested-pill ${b.is_contested ? 'show' : ''}">| CONTESTED! |</div>
            <div class="aim-circle red">${b.red_count}</div>
          </div>
        </div>
      `;
    });
    document.getElementById('rails-container').innerHTML = railsHtml;

    // 2. RENDER OVERWATCH 2 TAB SCREEN ROSTERS (IMAGE 2)
    let blueRowsHtml = '', redRowsHtml = '';

    const roleTitlesBlue = ['TITAN', 'GLADIATOR', 'SUPERFAN', 'STRIKER'];
    const roleTitlesRed = ['VANGUARD', 'SNIPER', 'GLADIATOR', 'ASSAULT'];

    state.robots.forEach(r => {
      const isRed = r.team === 'Red';
      const roleTitle = isRed ? roleTitlesRed[(r.id - 1) % 4] : roleTitlesBlue[(r.id - 5) % 4];
      const isLocking = !!r.current_marker;
      const lockStr = r.current_marker ? `BASE ${r.current_marker} LOCKED` : 'FREE PATROL';
      const hpPct = Math.max(0, Math.min(100, (r.hp / r.max_hp) * 100));

      const rowHtml = `
        <div class="ow-player-row">
          <div class="role-icon-box">
            <div class="s1-shield-icon">S1</div>
          </div>

          <div class="pilot-name-cell">
            <div class="s1-chassis-avatar">#0${r.id}</div>
            <div class="pilot-text-wrap">
              <div class="pilot-handle">${isRed ? 'RED' : 'BLUE'}_UNIT_0${r.id}</div>
              <div class="pilot-rank-sub">▲ ${roleTitle}</div>
            </div>
          </div>

          <div class="target-badge-cell">
            <div class="ow-target-tag ${isLocking ? 'locking' : ''}">${lockStr}</div>
          </div>

          <div class="hp-cell-wrap">
            <div class="hp-numbers-row">
              <span>HULL INTEGRITY</span>
              <span>${r.hp} / ${r.max_hp} HP</span>
            </div>
            <div class="ow-hp-track">
              <div class="ow-hp-bar" style="width: ${hpPct}%;"></div>
            </div>
          </div>

          <div class="status-cell">
            <span style="color: ${r.is_alive ? '#fff' : '#ff4d4d'};">${r.is_alive ? 'NORMAL' : 'ELIMINATED'}</span>
          </div>

          <div class="score-cell">
            <span>${r.hp > 0 ? (r.current_marker ? '1' : '0') : '0'}</span>
          </div>
        </div>
      `;

      if (isRed) redRowsHtml += rowHtml; else blueRowsHtml += rowHtml;
    });

    document.getElementById('blue-rows-container').innerHTML = blueRowsHtml;
    document.getElementById('red-rows-container').innerHTML = redRowsHtml;

  } catch(e) {
    console.error('Update error:', e);
  }
}

async function sendAction(cmd) {
  try {
    if (cmd === 'start') playSound('start');
    await fetch(`/api/action?cmd=${cmd}`, { method: 'POST' });
    updateUI();
  } catch(e) {
    console.error(e);
  }
}

function toggleFullscreen() {
  if (!document.fullscreenElement) {
    document.documentElement.requestFullscreen().catch(() => {});
  } else {
    document.exitFullscreen().catch(() => {});
  }
}

// Global hotkeys
window.addEventListener('keydown', (e) => {
  if (e.target.tagName === 'INPUT') return;
  if (e.code === 'Space') {
    e.preventDefault();
    if (lastState && lastState.status === 'Running') {
      sendAction('pause');
    } else {
      sendAction('start');
    }
  } else if (e.key === 'r' || e.key === 'R') {
    sendAction('reset');
  } else if (e.key === 'f' || e.key === 'F') {
    toggleFullscreen();
  }
});

setInterval(updateUI, 100);
updateUI();
</script>
</body>
</html>
"#;

#[tokio::main]
async fn main() {
    println!("============================================================");
    println!(" [RoboMaster 4v4 Referee Server] - E-Sports Scoreboard");
    println!("============================================================");

    let arena = Arc::new(Mutex::new(ArenaState::new_4v4()));
    let arena_for_sim = arena.clone();

    // Spawn 10Hz real-time simulation background task
    tokio::spawn(async move {
        let mut sim_step = 0;
        loop {
            sleep(Duration::from_millis(100)).await;
            let mut state = arena_for_sim.lock().await;

            if state.status == GameStatus::Running {
                sim_step += 1;
                // Every 1 second (10 steps), decrease match timer
                if sim_step % 10 == 0 && state.time_remaining_secs > 0 {
                    state.time_remaining_secs -= 1;
                    if state.time_remaining_secs == 0 {
                        state.status = GameStatus::Finished;
                    }
                }
                state.step_simulation(0.1);
            }
        }
    });

    let port = 8080;
    let udp_port = 40925;

    // Spawn High-Speed UDP Telemetry Listener (port 40925)
    let arena_for_udp = arena.clone();
    tokio::spawn(async move {
        match UdpSocket::bind(format!("0.0.0.0:{}", udp_port)).await {
            Ok(sock) => {
                println!(">>> [Referee UDP] Real-time telemetry receiver active on port {}", udp_port);
                let mut buf = [0u8; 1024];
                loop {
                    if let Ok((n, _src)) = sock.recv_from(&mut buf).await {
                        if let Ok(report) = serde_json::from_slice::<RobotTelemetryReport>(&buf[..n]) {
                            let mut state = arena_for_udp.lock().await;
                            if let Some(r) = state.robots.iter_mut().find(|r| r.id == report.robot_id) {
                                r.hp = report.hp;
                                r.max_hp = report.max_hp;
                                r.is_alive = report.is_alive;
                                r.current_marker = report.current_marker;
                            }
                        }
                    }
                }
            }
            Err(e) => eprintln!("Failed to bind UDP telemetry port {}: {}", udp_port, e),
        }
    });

    let listener = TcpListener::bind(format!("0.0.0.0:{}", port))
        .await
        .expect("Failed to bind port 8080");

    println!("\n>>> 심판 전광판 웹 대시보드가 준비되었습니다!");
    println!(">>> 브라우저, 빔프로젝터, 대형 TV에서 아래 주소로 접속하세요:");
    println!("    * 로컬 접속:   http://localhost:{}", port);
    println!("    * 경기장 공유기: http://<현재_PC_IP>:{}", port);
    println!("    * UDP 텔레메트리 포트: 0.0.0.0:{}\n", udp_port);

    loop {
        if let Ok((mut socket, _)) = listener.accept().await {
            let arena_clone = arena.clone();
            tokio::spawn(async move {
                handle_http_request(&mut socket, arena_clone).await;
            });
        }
    }
}

async fn handle_http_request(socket: &mut TcpStream, arena: Arc<Mutex<ArenaState>>) {
    let mut buf = [0u8; 2048];
    if let Ok(n) = socket.read(&mut buf).await {
        if n == 0 {
            return;
        }
        let req = String::from_utf8_lossy(&buf[..n]);
        let first_line = req.lines().next().unwrap_or("");

        if first_line.starts_with("GET /api/state") {
            let state = arena.lock().await;
            if let Ok(json) = serde_json::to_string(&*state) {
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\n\r\n{}",
                    json.len(),
                    json
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            }
        } else if first_line.starts_with("POST /api/robot/report") {
            if let Some(body_start) = req.find("\r\n\r\n") {
                let body = &req[body_start + 4..];
                if let Ok(report) = serde_json::from_str::<RobotTelemetryReport>(body.trim()) {
                    let mut state = arena.lock().await;
                    if let Some(r) = state.robots.iter_mut().find(|r| r.id == report.robot_id) {
                        r.hp = report.hp;
                        r.max_hp = report.max_hp;
                        r.is_alive = report.is_alive;
                        r.current_marker = report.current_marker;
                    }
                }
            }
            let resp = "HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: *\r\nContent-Type: application/json\r\nContent-Length: 15\r\n\r\n{\"status\":\"ok\"}";
            let _ = socket.write_all(resp.as_bytes()).await;
        } else if first_line.starts_with("POST /api/action?cmd=start") {
            let mut state = arena.lock().await;
            state.status = GameStatus::Running;

            // If no active robot is reporting a marker, populate default demo targets for initial demonstration
            let has_active_locks = state.robots.iter().any(|r| r.current_marker.is_some());
            if !has_active_locks && state.robots.len() >= 8 {
                state.robots[0].current_marker = Some(MarkerId::A); // Red 1 -> A
                state.robots[1].current_marker = Some(MarkerId::B); // Red 2 -> B
                state.robots[2].current_marker = Some(MarkerId::C); // Red 3 -> C
                state.robots[3].current_marker = Some(MarkerId::D); // Red 4 -> D
                state.robots[4].current_marker = Some(MarkerId::A); // Blue 5 -> A (Tug of war at A!)
                state.robots[5].current_marker = Some(MarkerId::B); // Blue 6 -> B (Tug of war at B!)
                state.robots[6].current_marker = Some(MarkerId::C); // Blue 7 -> C (Tug of war at C!)
                state.robots[7].current_marker = Some(MarkerId::D); // Blue 8 -> D (Tug of war at D!)
            }

            let resp = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK";
            let _ = socket.write_all(resp.as_bytes()).await;
        } else if first_line.starts_with("POST /api/action?cmd=pause") {
            let mut state = arena.lock().await;
            state.status = GameStatus::Waiting;
            let resp = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK";
            let _ = socket.write_all(resp.as_bytes()).await;
        } else if first_line.starts_with("POST /api/action?cmd=reset") {
            let mut state = arena.lock().await;
            *state = ArenaState::new_4v4();
            let resp = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK";
            let _ = socket.write_all(resp.as_bytes()).await;
        } else {
            // Serve Dashboard HTML
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\r\n{}",
                DASHBOARD_HTML.as_bytes().len(),
                DASHBOARD_HTML
            );
            let _ = socket.write_all(resp.as_bytes()).await;
        }
    }
}
