"use strict";
const config = window.PDVR_CONFIG || {};
const maxChannels = Number(config.maxChannels) || 0;
const host = window.location.hostname || "127.0.0.1";
const hlsPort = Number(config.hlsPort) || 8888;
const rtspPort = Number(config.rtspPort) || 8554;
const webRtcEnabled = Boolean(config.webRtcEnabled);
const webRtcPort = Number(config.webRtcPort) || 8889;
document.getElementById("channels").textContent = "Channels: " + maxChannels;
document.getElementById("rtsp-port").textContent = "RTSP port: " + rtspPort;
document.getElementById("hls-port").textContent = "HLS port: " + hlsPort;
const grid = document.getElementById("grid");
const supportsNativeHls = (() => {
  const video = document.createElement("video");
  return Boolean(video.canPlayType("application/vnd.apple.mpegurl") || video.canPlayType("application/x-mpegURL"));
})();
const setStatus = (node, message) => {
  node.textContent = message || "";
  node.dataset.state = message ? "visible" : "hidden";
};
const createNativeHlsPlayer = (container, playlistUrl, channelLabel) => {
  const video = document.createElement("video");
  const status = document.createElement("div");
  status.className = "player-status";
  status.dataset.state = "hidden";
  video.controls = true;
  video.autoplay = true;
  video.muted = true;
  video.playsInline = true;
  video.setAttribute("aria-label", channelLabel + " live stream");
  video.addEventListener("loadeddata", () => setStatus(status, ""));
  video.addEventListener("error", () => setStatus(status, "Playback error. Open the HLS page for this channel."));
  video.addEventListener("stalled", () => setStatus(status, "Stream stalled. Retrying…"));
  video.addEventListener("waiting", () => setStatus(status, "Waiting for live video…"));
  video.addEventListener("playing", () => setStatus(status, ""));
  video.src = playlistUrl;
  const playPromise = video.play();
  if (playPromise && typeof playPromise.catch === "function") {
    playPromise.catch(() => setStatus(status, "Autoplay blocked. Use controls to start playback."));
  }
  container.appendChild(video);
  container.appendChild(status);
};
const createIframePlayer = (container, hlsUrl, channelLabel) => {
  const iframe = document.createElement("iframe");
  iframe.loading = "lazy";
  iframe.src = hlsUrl + "?controls=1&muted=1&autoplay=1&playsinline=1";
  iframe.title = channelLabel;
  container.appendChild(iframe);
};
for (let ch = 1; ch <= maxChannels; ch += 1) {
  const hlsUrl = "http://" + host + ":" + hlsPort + "/ch" + ch;
  const playlistUrl = hlsUrl + "/index.m3u8";
  const rtspUrl = "rtsp://" + host + ":" + rtspPort + "/ch" + ch;
  const webRtcUrl = "http://" + host + ":" + webRtcPort + "/ch" + ch;
  const channelLabel = "Channel " + ch;
  const card = document.createElement("article");
  const player = document.createElement("div");
  card.className = "card";
  player.className = "player";
  card.innerHTML = '<div class="card-header"><h2>' + channelLabel + '</h2><code>' + rtspUrl + '</code></div>' +
    '<div class="card-links"><a href="' + hlsUrl + '" target="_blank" rel="noreferrer">Open HLS page</a>' +
    '<a href="' + playlistUrl + '" target="_blank" rel="noreferrer">Open HLS playlist</a>' +
    (webRtcEnabled ? '<a href="' + webRtcUrl + '" target="_blank" rel="noreferrer">Open WebRTC page</a>' : "") + "</div>";
  if (supportsNativeHls) createNativeHlsPlayer(player, playlistUrl, channelLabel);
  else createIframePlayer(player, hlsUrl, channelLabel);
  card.insertBefore(player, card.querySelector(".card-links"));
  grid.appendChild(card);
}
