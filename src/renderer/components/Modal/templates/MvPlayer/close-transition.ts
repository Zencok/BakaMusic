function waitForOpacityTransition(element: HTMLElement | null, fallbackMs: number) {
    const page = element?.ownerDocument;
    const view = page?.defaultView;
    if (!element || !page || !view || page.hidden || view.matchMedia("(prefers-reduced-motion: reduce)").matches) {
        return Promise.resolve();
    }
    return new Promise<void>((resolve) => {
        const finish = () => {
            view.clearTimeout(timer);
            element.removeEventListener("transitionend", onTransitionEnd);
            page.removeEventListener("visibilitychange", onVisibilityChange);
            resolve();
        };
        const onTransitionEnd = (event: TransitionEvent) => {
            if (event.target === element && event.propertyName === "opacity") finish();
        };
        const onVisibilityChange = () => {
            if (page.hidden) finish();
        };
        const timer = view.setTimeout(finish, fallbackMs);
        element.addEventListener("transitionend", onTransitionEnd);
        page.addEventListener("visibilitychange", onVisibilityChange);
    });
}

export async function finishVideoClose(
    curtain: HTMLElement | null,
    player: HTMLElement | null,
    retirePlayback: () => void | Promise<void>,
    onClose: () => void,
) {
    await waitForOpacityTransition(curtain, 120);
    await Promise.all([retirePlayback(), waitForOpacityTransition(player, 150)]);
    onClose();
}
