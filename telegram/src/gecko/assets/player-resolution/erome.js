if (/^\/a\/[A-Za-z0-9_-]{1,64}$/.test(location.pathname)) {
    const robots = (document.querySelector('meta[name="robots"]')?.content || '')
        .toLowerCase().split(',').map(value => value.trim());
    if (!robots.includes('index') || robots.includes('noindex')) {
        browser.runtime.sendNativeMessage('resolution', {unavailable: true}).catch(() => {});
    } else {
        let active;
        let playback;
        let focused = false;
        let resumed = false;
        let last = '';

        function mediaId(video) {
            if (!video?.matches('video') || !video.closest('.media-group')) return '';
            const id = video.closest('.player[id]')?.id || video.id.replace(/_html5_api$/, '');
            return /^[A-Za-z0-9_-]{1,64}$/.test(id) ? id : '';
        }

        function allowedSource(value, host, extension) {
            try {
                const url = new URL(value);
                return url.protocol === 'https:' && !url.username && !url.password && !url.port
                    && host.test(url.hostname) && extension.test(url.pathname);
            } catch (_) {
                return false;
            }
        }

        function publicMp4(value) {
            return allowedSource(value, /^v[0-9]{1,4}\.erome\.com$/, /\.mp4$/i);
        }

        function officialVideo(video) {
            return mediaId(video) && publicMp4(video.currentSrc);
        }

        function prepareVideo(group) {
            const frame = group.querySelector('.video');
            if (!frame || frame.querySelector('.gallery-erome-video')) return;
            const original = frame.querySelector('video');
            let id = mediaId(original);
            let src = original && [...original.querySelectorAll('source[src]')].map(node => node.src).find(publicMp4);
            if (!src && publicMp4(original?.currentSrc)) src = original.currentSrc;
            if (!src) {
                const markup = group.querySelector('.img[data-html]')?.getAttribute('data-html');
                if (markup && markup.length <= 4096) {
                    const template = document.createElement('template');
                    template.innerHTML = markup;
                    const clip = template.content.querySelector('video');
                    if (clip) {
                        src = [...clip.querySelectorAll('source[src]')].map(node => node.src).find(publicMp4);
                        id ||= clip.id;
                    }
                }
            }
            if (!src || !/^[A-Za-z0-9_-]{1,64}$/.test(id)) return;

            const video = document.createElement('video');
            video.id = id;
            video.className = 'gallery-erome-video';
            video.controls = true;
            video.playsInline = true;
            video.preload = 'none';
            const poster = original?.poster || group.querySelector('.img')?.getAttribute('data-poster');
            if (allowedSource(poster, /^s[0-9]{1,4}\.erome\.com$/, /\.(?:jpg|jpeg|png|webp|avif)$/i)) video.poster = poster;
            video.src = src;
            frame.replaceChildren(video);
        }

        function hideChatLinks() {
            for (const link of document.querySelectorAll('a, button, [role="button"]')) {
                const label = link.getAttribute('aria-label') || link.getAttribute('title') || link.textContent.trim();
                if (label.length <= 60 && /\bsex\s*chat\b/i.test(label)
                        && !link.closest('dialog, [role="dialog"], [aria-modal="true"]')) {
                    link.classList.add('gallery-erome-chat');
                }
            }
        }

        function seek(video, id, durationMs) {
            if (resumed || video.paused || id !== playback?.resumeMedia || !playback.resumeMs
                    || Math.abs(durationMs - playback.expectedDurationMs) > 2000) return;
            if (video.currentTime >= 5) {
                resumed = true;
                return;
            }
            const at = playback.resumeMs / 1000;
            for (let i = 0; i < video.seekable.length; i++) {
                if (at >= video.seekable.start(i) && at < video.seekable.end(i)) {
                    resumed = true;
                    video.currentTime = at;
                    return;
                }
            }
        }

        function report() {
            const groups = document.querySelectorAll('.media-group');
            if (!groups.length) return;
            if (!focused) {
                for (const group of groups) prepareVideo(group);
                document.documentElement.classList.add('gallery-erome-album');
                groups[0].scrollIntoView({block: 'start'});
                focused = true;
            }
            hideChatLinks();
            const data = {focused, nativePlayers: document.querySelectorAll('.gallery-erome-video').length};
            if (officialVideo(active)) {
                const duration = Math.round(active.duration * 1000);
                const seconds = Math.floor(active.currentTime);
                const id = mediaId(active);
                if (Number.isFinite(duration) && duration > 0) {
                    seek(active, id, duration);
                    if (!active.seeking && (active.ended || seconds >= 5)) {
                        data.positionMs = active.ended ? duration : Math.min(duration, seconds * 1000);
                        data.durationMs = duration;
                        data.media = id;
                    }
                }
            }
            const json = JSON.stringify(data);
            if (json === last) return;
            last = json;
            browser.runtime.sendNativeMessage('resolution', data).then(reply => {
                if (playback || !reply) return;
                playback = typeof reply === 'string' ? JSON.parse(reply) : reply;
                if (playback?.resumeMedia && playback.resumeMs) {
                    const saved = [...document.querySelectorAll('.media-group video')]
                        .find(video => mediaId(video) === playback.resumeMedia);
                    saved?.closest('.media-group')?.scrollIntoView({block: 'start'});
                }
            }).catch(() => { last = ''; });
        }

        for (const event of ['playing', 'timeupdate']) {
            document.addEventListener(event, change => {
                if (!change.target.paused && officialVideo(change.target)) active = change.target;
                report();
            }, true);
        }
        document.addEventListener('error', event => {
            if (!event.target.matches?.('video.gallery-erome-video') || !event.target.error) return;
            browser.runtime.sendNativeMessage('resolution', {mediaError: event.target.error.code}).catch(() => {});
        }, true);
        for (const event of ['seeked', 'ended']) document.addEventListener(event, report, true);
        setInterval(report, 750);
        report();
    }
}
