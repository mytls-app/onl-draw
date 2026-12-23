(() => {
  'use strict';

  const video = document.getElementById('screen');
  const overlay = document.getElementById('overlay');
  const ctx = overlay.getContext('2d');

  const connectOverlay = document.getElementById('connect-overlay');
  const serverInfoEl = document.getElementById('server-info');
  const errorBoxEl = document.getElementById('error-box');
  const btnConnect = document.getElementById('btn-connect');
  const chkFullscreen = document.getElementById('chk-fullscreen');

  const hud = document.getElementById('hud');
  const hudToggle = document.getElementById('hud-toggle');
  const statusDot = document.getElementById('status-dot');
  const hudLabel = document.getElementById('hud-label');
  const statsText = document.getElementById('stats-text');
  const modeLeftBtn = document.getElementById('mode-left');
  const modeHoverBtn = document.getElementById('mode-hover');
  const modeRightBtn = document.getElementById('mode-right');
  const btnCursor = document.getElementById('btn-cursor');
  const btnFullscreen = document.getElementById('btn-fullscreen');
  const btnReconnect = document.getElementById('btn-reconnect');

  let pc = null;
  let dataChannel = null;
  let statsTimer = null;
  let lastBytesReceived = 0;
  let lastStatsTime = 0;

  let inputMode = 'left'; // 'left' | 'hover' | 'right'
  let showCursorRing = true;
  let activePointerId = null;
  let isPointerDown = false;
  let pointerPos = null; // { clientX, clientY }

  let serverInfo = null;

  // Register Service Worker for PWA installability
  if ('serviceWorker' in navigator) {
    window.addEventListener('load', () => {
      navigator.serviceWorker.register('/sw.js').catch(() => {});
    });
  }

  function resizeOverlay() {
    const dpr = window.devicePixelRatio || 1;
    overlay.width = Math.round(window.innerWidth * dpr);
    overlay.height = Math.round(window.innerHeight * dpr);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    drawCursorRing();
  }
  window.addEventListener('resize', resizeOverlay);
  resizeOverlay();

  function drawCursorRing() {
    ctx.clearRect(0, 0, window.innerWidth, window.innerHeight);
    if (!showCursorRing || !pointerPos) return;
    const { clientX, clientY } = pointerPos;
    ctx.save();
    ctx.beginPath();
    ctx.arc(clientX, clientY, isPointerDown ? 10 : 14, 0, Math.PI * 2);
    ctx.lineWidth = isPointerDown ? 2 : 1.5;
    ctx.strokeStyle =
      inputMode === 'right'
        ? 'rgba(251, 191, 36, 0.9)'
        : inputMode === 'hover'
          ? 'rgba(148, 163, 184, 0.85)'
          : isPointerDown
            ? 'rgba(56, 189, 248, 0.95)'
            : 'rgba(56, 189, 248, 0.6)';
    ctx.stroke();
    ctx.restore();
  }

  function setStatus(state, label) {
    statusDot.className = `dot ${state}`;
    hudLabel.textContent = label;
  }

  function showError(msg) {
    if (!msg) {
      errorBoxEl.classList.add('hidden');
      errorBoxEl.textContent = '';
      return;
    }
    errorBoxEl.textContent = msg;
    errorBoxEl.classList.remove('hidden');
  }

  function setMode(mode) {
    if (isPointerDown) {
      sendEvent({ type: 'cancel' });
      isPointerDown = false;
    }
    inputMode = mode;
    modeLeftBtn.classList.toggle('active', mode === 'left');
    modeHoverBtn.classList.toggle('active', mode === 'hover');
    modeRightBtn.classList.toggle('active', mode === 'right');
    drawCursorRing();
  }

  async function fetchServerInfo() {
    try {
      const res = await fetch('/api/info', { cache: 'no-store' });
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      serverInfo = await res.json();
      serverInfoEl.textContent =
        `画面: ${serverInfo.monitor_name} (${serverInfo.screen_width}x${serverInfo.screen_height})\n` +
        `配信: ${serverInfo.stream_width}x${serverInfo.stream_height} / ${serverInfo.fps} fps / ${serverInfo.bitrate_kbps} kbps`;
      serverInfoEl.style.whiteSpace = 'pre-line';
    } catch (err) {
      serverInfoEl.textContent = `PCサーバー情報取得失敗: ${err.message}`;
    }
  }
  fetchServerInfo();

  function sendEvent(payload) {
    if (!dataChannel || dataChannel.readyState !== 'open') return;
    try {
      dataChannel.send(JSON.stringify(payload));
    } catch (_) {}
  }

  /**
   * Computes the exact rendered rectangle of the video inside `#screen`
   * taking `object-fit: contain` letterboxing/pillarboxing into account.
   */
  function getVideoContentRect() {
    const rect = video.getBoundingClientRect();
    const vw = video.videoWidth || (serverInfo && serverInfo.stream_width) || 0;
    const vh = video.videoHeight || (serverInfo && serverInfo.stream_height) || 0;
    if (!vw || !vh || !rect.width || !rect.height) {
      return rect;
    }

    const elemRatio = rect.width / rect.height;
    const videoRatio = vw / vh;
    let width, height, left, top;

    if (videoRatio > elemRatio) {
      width = rect.width;
      height = width / videoRatio;
      left = rect.left;
      top = rect.top + (rect.height - height) / 2;
    } else {
      height = rect.height;
      width = height * videoRatio;
      top = rect.top;
      left = rect.left + (rect.width - width) / 2;
    }
    return { left, top, width, height };
  }

  function toNormalized(clientX, clientY, clamp = true) {
    const r = getVideoContentRect();
    if (!r.width || !r.height) return null;
    const nx = (clientX - r.left) / r.width;
    const ny = (clientY - r.top) / r.height;
    if (!clamp && (nx < 0 || nx > 1 || ny < 0 || ny > 1)) {
      return null;
    }
    return {
      x: Math.min(1, Math.max(0, nx)),
      y: Math.min(1, Math.max(0, ny)),
    };
  }

  function cleanupConnection() {
    if (statsTimer) {
      clearInterval(statsTimer);
      statsTimer = null;
    }
    if (dataChannel) {
      try { dataChannel.close(); } catch (_) {}
      dataChannel = null;
    }
    if (pc) {
      try { pc.close(); } catch (_) {}
      pc = null;
    }
    isPointerDown = false;
    activePointerId = null;
    video.srcObject = null;
    lastBytesReceived = 0;
    lastStatsTime = 0;
  }

  async function waitForIceGatheringComplete(peerConnection, timeoutMs = 4000) {
    if (peerConnection.iceGatheringState === 'complete') return;
    await new Promise((resolve) => {
      const timer = setTimeout(() => {
        peerConnection.removeEventListener('icegatheringstatechange', onChange);
        resolve();
      }, timeoutMs);
      function onChange() {
        if (peerConnection.iceGatheringState === 'complete') {
          clearTimeout(timer);
          peerConnection.removeEventListener('icegatheringstatechange', onChange);
          resolve();
        }
      }
      peerConnection.addEventListener('icegatheringstatechange', onChange);
    });
  }

  function startStatsPolling() {
    if (statsTimer) clearInterval(statsTimer);
    statsTimer = setInterval(async () => {
      if (!pc) return;
      try {
        const stats = await pc.getStats();
        let fps = null;
        let width = null;
        let height = null;
        let kbps = null;
        let rttMs = null;

        stats.forEach((report) => {
          if (report.type === 'inbound-rtp' && report.kind === 'video') {
            if (typeof report.framesPerSecond === 'number') {
              fps = Math.round(report.framesPerSecond);
            }
            width = report.frameWidth || width;
            height = report.frameHeight || height;
            if (typeof report.bytesReceived === 'number' && typeof report.timestamp === 'number') {
              if (lastStatsTime > 0 && report.timestamp > lastStatsTime) {
                const deltaBytes = report.bytesReceived - lastBytesReceived;
                const deltaSec = (report.timestamp - lastStatsTime) / 1000;
                if (deltaBytes >= 0 && deltaSec > 0) {
                  kbps = Math.round((deltaBytes * 8) / 1000 / deltaSec);
                }
              }
              lastBytesReceived = report.bytesReceived;
              lastStatsTime = report.timestamp;
            }
          } else if (report.type === 'candidate-pair' && report.state === 'succeeded') {
            if (typeof report.currentRoundTripTime === 'number') {
              rttMs = Math.round(report.currentRoundTripTime * 1000);
            }
          }
        });

        const parts = [];
        if (width && height) parts.push(`${width}x${height}`);
        if (fps !== null) parts.push(`${fps}fps`);
        if (kbps !== null) parts.push(`${(kbps / 1000).toFixed(1)}Mbps`);
        if (rttMs !== null) parts.push(`${rttMs}ms`);
        statsText.textContent = parts.length ? parts.join(' | ') : '--';
      } catch (_) {}
    }, 1000);
  }

  async function requestFullscreenIfNeeded() {
    if (document.fullscreenElement) return;
    try {
      await document.documentElement.requestFullscreen({ navigationUI: 'hide' });
    } catch (_) {}
  }

  async function connect() {
    cleanupConnection();
    showError('');
    btnConnect.disabled = true;
    btnConnect.textContent = '接続中...';
    setStatus('connecting', '接続中...');

    try {
      if (chkFullscreen.checked) {
        await requestFullscreenIfNeeded();
      }

      pc = new RTCPeerConnection({ iceServers: [] });

      // Receive-only video transceiver (PC -> Android)
      pc.addTransceiver('video', { direction: 'recvonly' });

      // Ordered reliable DataChannel guarantees stroke order & zero stuck clicks on LAN
      dataChannel = pc.createDataChannel('input', { ordered: true });
      dataChannel.onopen = () => {
        setStatus('connected', '接続済');
      };
      dataChannel.onclose = () => {
        if (pc && pc.connectionState !== 'connected') {
          setStatus('disconnected', '切断');
        }
      };

      pc.ontrack = (event) => {
        if (event.receiver) {
          try {
            if ('playoutDelayHint' in event.receiver) {
              event.receiver.playoutDelayHint = 0;
            }
            if ('jitterBufferTarget' in event.receiver) {
              event.receiver.jitterBufferTarget = 0;
            }
          } catch (_) {}
        }
        if (event.streams && event.streams[0]) {
          video.srcObject = event.streams[0];
        } else {
          video.srcObject = new MediaStream([event.track]);
        }
        video.play().catch(() => {});
      };

      pc.onconnectionstatechange = () => {
        if (!pc) return;
        const st = pc.connectionState;
        if (st === 'connected') {
          setStatus('connected', '接続済');
          connectOverlay.classList.add('hidden');
          hud.classList.remove('hidden');
          startStatsPolling();
        } else if (st === 'connecting') {
          setStatus('connecting', '接続中...');
        } else if (st === 'disconnected' || st === 'failed' || st === 'closed') {
          setStatus('disconnected', '切断');
          statsText.textContent = '--';
          isPointerDown = false;
          activePointerId = null;
        }
      };

      const offer = await pc.createOffer();
      await pc.setLocalDescription(offer);
      await waitForIceGatheringComplete(pc);

      const res = await fetch('/api/offer', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          type: pc.localDescription.type,
          sdp: pc.localDescription.sdp,
        }),
      });

      if (!res.ok) {
        let errText = `HTTP ${res.status}`;
        try {
          const data = await res.json();
          if (data.error) errText = data.error;
        } catch (_) {}
        throw new Error(errText);
      }

      const answer = await res.json();
      await pc.setRemoteDescription(new RTCSessionDescription(answer));
      hud.classList.remove('hidden');
      connectOverlay.classList.add('hidden');
      startStatsPolling();
    } catch (err) {
      cleanupConnection();
      setStatus('disconnected', 'エラー');
      connectOverlay.classList.remove('hidden');
      showError(`接続に失敗しました: ${err.message}\nPC側サーバーが起動しているか、同じLAN(Wi-Fi)にいるか確認してください。`);
    } finally {
      btnConnect.disabled = false;
      btnConnect.textContent = '接続して開始';
    }
  }

  // ---------------- Pointer Events -> PC Mouse ----------------
  overlay.addEventListener('contextmenu', (e) => e.preventDefault());

  overlay.addEventListener('pointerdown', (e) => {
    e.preventDefault();
    if (activePointerId !== null && activePointerId !== e.pointerId) {
      // Ignore extra fingers/palm while a primary stroke is active.
      return;
    }

    const pt = toNormalized(e.clientX, e.clientY, false);
    if (!pt) return;

    activePointerId = e.pointerId;
    isPointerDown = true;
    pointerPos = { clientX: e.clientX, clientY: e.clientY };
    drawCursorRing();

    try { overlay.setPointerCapture(e.pointerId); } catch (_) {}

    if (inputMode === 'right') {
      sendEvent({ type: 'click', x: pt.x, y: pt.y, button: 'right' });
      isPointerDown = false;
      activePointerId = null;
      // Auto-return to drawing mode after one right click for convenience.
      setMode('left');
      return;
    }

    if (inputMode === 'hover') {
      sendEvent({ type: 'move', x: pt.x, y: pt.y });
      return;
    }

    sendEvent({ type: 'down', x: pt.x, y: pt.y, button: 'left' });
  });

  overlay.addEventListener('pointermove', (e) => {
    e.preventDefault();
    const isActive = activePointerId === e.pointerId;
    const isPenHover = e.pointerType === 'pen' && !isPointerDown && activePointerId === null;

    if (!isActive && !isPenHover) {
      return;
    }

    pointerPos = { clientX: e.clientX, clientY: e.clientY };
    drawCursorRing();

    if (isActive && isPointerDown && inputMode === 'left') {
      const coalesced = typeof e.getCoalescedEvents === 'function' ? e.getCoalescedEvents() : [e];
      for (const ce of coalesced) {
        const pt = toNormalized(ce.clientX, ce.clientY, true);
        if (pt) {
          sendEvent({ type: 'move', x: pt.x, y: pt.y });
        }
      }
    } else {
      const pt = toNormalized(e.clientX, e.clientY, isActive);
      if (pt) {
        sendEvent({ type: 'move', x: pt.x, y: pt.y });
      }
    }
  });

  function endPointer(e, cancel = false) {
    if (activePointerId !== e.pointerId) return;
    e.preventDefault();
    pointerPos = cancel ? null : { clientX: e.clientX, clientY: e.clientY };

    if (isPointerDown && inputMode === 'left') {
      if (cancel) {
        sendEvent({ type: 'cancel' });
      } else {
        const pt = toNormalized(e.clientX, e.clientY, true);
        if (pt) {
          sendEvent({ type: 'up', x: pt.x, y: pt.y, button: 'left' });
        } else {
          sendEvent({ type: 'cancel' });
        }
      }
    }

    isPointerDown = false;
    activePointerId = null;
    try { overlay.releasePointerCapture(e.pointerId); } catch (_) {}
    drawCursorRing();
  }

  overlay.addEventListener('pointerup', (e) => endPointer(e, false));
  overlay.addEventListener('pointercancel', (e) => endPointer(e, true));
  overlay.addEventListener('lostpointercapture', (e) => endPointer(e, true));

  // Safeguard: never leave left button pressed if tab loses focus or switches app
  window.addEventListener('blur', () => {
    if (isPointerDown) {
      sendEvent({ type: 'cancel' });
      isPointerDown = false;
      activePointerId = null;
      drawCursorRing();
    }
  });
  document.addEventListener('visibilitychange', () => {
    if (document.hidden && isPointerDown) {
      sendEvent({ type: 'cancel' });
      isPointerDown = false;
      activePointerId = null;
      drawCursorRing();
    }
  });

  // ---------------- HUD controls ----------------
  btnConnect.addEventListener('click', connect);
  btnReconnect.addEventListener('click', connect);
  hudToggle.addEventListener('click', () => {
    hud.classList.toggle('collapsed');
  });
  modeLeftBtn.addEventListener('click', () => setMode('left'));
  modeHoverBtn.addEventListener('click', () => setMode('hover'));
  modeRightBtn.addEventListener('click', () => setMode('right'));

  btnCursor.addEventListener('click', () => {
    showCursorRing = !showCursorRing;
    btnCursor.classList.toggle('active', showCursorRing);
    drawCursorRing();
  });

  btnFullscreen.addEventListener('click', async () => {
    if (document.fullscreenElement) {
      try { await document.exitFullscreen(); } catch (_) {}
    } else {
      await requestFullscreenIfNeeded();
    }
  });
})();
