if (location.pathname === "/view_video.php" && /^[A-Za-z0-9_-]{1,64}$/.test(new URLSearchParams(location.search).get("viewkey") || "")) {
    let focused = false;
    let lastReport = "";
    let playback;
    let resumeDone = false;

    function resumeIfSeekable(video, durationMs) {
        if (resumeDone || video.paused || video.seeking) return;
        const target = playback.resumeMs / 1000;
        if (!target || video.currentTime >= 5 || playback.resumeMs >= durationMs - 2000) {
            resumeDone = true;
            return;
        }
        for (let i = 0; i < video.seekable.length; i++) {
            if (target >= video.seekable.start(i) && target < video.seekable.end(i)) {
                resumeDone = true;
                video.currentTime = target;
                return;
            }
        }
    }

    function report() {
        const root = document.querySelector("#videoShow .video-element-wrapper-js > .playerFlvContainer")
            || document.getElementById("player");
        const initialVideo = root?.querySelector("video");
        if (!initialVideo || !root.querySelector(".mgp_videoElement, .mgp_btn-settings, .mgp_btn-quality")) return false;
        const media = [...document.querySelectorAll("video.mgp_videoElement"), ...root.querySelectorAll("video")];
        const matching = media.filter(video => video.videoWidth > 0 && (!playback
            || Math.abs(Math.round(video.duration * 1000) - playback.expectedDurationMs) <= 2000));
        const video = matching.find(element => !element.paused) || matching[0] || initialVideo;
        if (!focused) {
            for (const [key, value] of Object.entries({
                position: "fixed", inset: "0", width: "100vw", height: "100dvh", margin: "0",
                "max-width": "none", "max-height": "none", background: "#000", "z-index": "10"
            })) {
                root.style.setProperty(key, value, "important");
            }
            document.body.style.setProperty("overflow", "hidden", "important");
            const bounds = root.getBoundingClientRect();
            focused = bounds.width >= innerWidth * .95 && bounds.height >= innerHeight * .95
                && Math.abs(bounds.top) <= 3 && Math.abs(bounds.left) <= 3;
            if (!focused) return false;
            document.documentElement.classList.add("gallery-video-focused");
        }
        const data = {width: video.videoWidth, height: video.videoHeight, focused};
        const durationMs = Math.round(video.duration * 1000);
        if (Number.isFinite(durationMs) && durationMs > 0) data.durationMs = durationMs;
        // Confirm the catalogued video before using timing from the element shared by prerolls.
        if (playback?.expectedDurationMs > 0 && Math.abs(durationMs - playback.expectedDurationMs) <= 2000) {
            resumeIfSeekable(video, durationMs);
        }
        const mainCandidate = !playback || Math.abs(durationMs - playback.expectedDurationMs) <= 2000;
        if (mainCandidate && Number.isFinite(durationMs) && durationMs > 0) {
            const seconds = Math.floor(video.currentTime);
            if (!video.seeking && (video.ended || seconds >= 5)) {
                data.positionMs = video.ended ? durationMs : Math.min(durationMs, seconds * 1000);
            }
        }
        const snapshot = JSON.stringify(data);
        if (snapshot !== lastReport) {
            lastReport = snapshot;
            browser.runtime.sendNativeMessage("resolution", data).then(reply => {
                const config = typeof reply === "string" ? JSON.parse(reply) : reply;
                if (!playback && config && Number.isInteger(config.expectedDurationMs)) {
                    playback = config;
                    if (playback.resumeMs > 0) report();
                }
            }).catch(() => { lastReport = ""; });
        }
        return true;
    }

    for (const event of ["resize", "playing", "loadedmetadata", "canplay", "timeupdate", "seeked", "ended"]) {
        document.addEventListener(event, report, true);
    }
    const deadline = performance.now() + 18000;
    const timer = setInterval(() => {
        if (!report() && !focused && performance.now() >= deadline) clearInterval(timer);
    }, 750);
    report();
}
