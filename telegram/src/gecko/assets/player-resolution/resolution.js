if (location.pathname === "/view_video.php" && /^[A-Za-z0-9_-]{1,64}$/.test(new URLSearchParams(location.search).get("viewkey") || "")) {
    let focused = false;
    let lastReport = "";

    function report() {
        const root = document.querySelector("#videoShow .video-element-wrapper-js > .playerFlvContainer")
            || document.getElementById("player");
        const video = root?.querySelector("video");
        if (!video || !root.querySelector(".mgp_videoElement, .mgp_btn-settings, .mgp_btn-quality")) return false;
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
        const snapshot = JSON.stringify(data);
        if (snapshot !== lastReport) {
            lastReport = snapshot;
            browser.runtime.sendNativeMessage("resolution", data).catch(() => { lastReport = ""; });
        }
        return true;
    }

    for (const event of ["resize", "playing", "loadedmetadata", "canplay"]) {
        document.addEventListener(event, report, true);
    }
    const deadline = performance.now() + 18000;
    const timer = setInterval(() => {
        if (report() || performance.now() >= deadline) clearInterval(timer);
    }, 400);
    report();
}
