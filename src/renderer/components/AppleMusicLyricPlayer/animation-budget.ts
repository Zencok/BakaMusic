import classes from "@amll-core/styles/lyric-player.module.css";

/**
 * Paused, fill:both word transforms still retain compositor layers. AMLL keeps
 * the Animation objects and sets their time again when enabling a line, so idle
 * transforms can be cancelled without rebuilding words or changing lyric time.
 */
function isWordTransform(animation: Animation) {
    return animation.id === "float-word" || animation.id.startsWith("emphasize-word-");
}

function releaseInactiveAnimation(animation: Animation) {
    if ((animation.playState !== "paused" && animation.playState !== "finished")
        || !isWordTransform(animation)) {
        return;
    }
    const effect = animation.effect;
    if (!(effect instanceof KeyframeEffect) || !(effect.target instanceof Element)) {
        return;
    }
    const line = effect.target.closest(`.${classes.lyricMainLine}`);
    if (line && !line.classList.contains(classes.active)) {
        animation.cancel();
    }
}

/** Run at content/line boundaries, never as another per-frame animation loop. */
export function observeLyricAnimationBudget(root: HTMLElement) {
    const finishing = new Map<Animation, () => void>();
    const release = () => {
        const animations = new Set(root.getAnimations({ subtree: true }));
        for (const [animation, onFinish] of finishing) {
            if (!animations.has(animation)) {
                animation.removeEventListener("finish", onFinish);
                finishing.delete(animation);
            }
        }
        for (const animation of animations) {
            releaseInactiveAnimation(animation);
            if (animation.playState === "running" && isWordTransform(animation) && !finishing.has(animation)) {
                const onFinish = () => {
                    finishing.delete(animation);
                    // Reverse floats can end during a long interlude without
                    // another DOM mutation. Release their layers immediately.
                    releaseInactiveAnimation(animation);
                };
                finishing.set(animation, onFinish);
                animation.addEventListener("finish", onFinish, { once: true });
            }
        }
    };
    const observer = new MutationObserver(release);
    observer.observe(root, {
        childList: true,
        subtree: true,
        attributes: true,
        attributeFilter: ["class"],
    });
    release();
    return () => {
        observer.disconnect();
        for (const [animation, onFinish] of finishing) {
            animation.removeEventListener("finish", onFinish);
        }
        finishing.clear();
    };
}
