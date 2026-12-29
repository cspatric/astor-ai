// Goes along with a page that is shown beside its conversation. Such a page has
// an origin of its own, so nobody can look inside it: this tells how far it was
// scrolled, to put a newer version of it at the same place, and what went wrong.
// The lines of this come before those of the page, so they are not counted.
function accompany({ lines = 0, isMoving = () => false } = {}) {
  const tell = (astor, more) => parent.postMessage({ astor, ...more }, "*");
  let told = false;
  addEventListener("scroll", () => {
    if (told || isMoving()) return;
    told = true;
    requestAnimationFrame(() => {
      told = false;
      tell("scrolled", { y: scrollY });
    });
  }, { passive: true });
  addEventListener("message", ({ source, data }) => {
    if (source === parent && data?.astor === "scroll") scrollTo({ top: data.y, behavior: "instant" });
  });
  addEventListener("error", ({ target, message, lineno }) => {
    if (message) tell("problem", { kind: "script", text: String(message), line: Math.max(0, lineno - lines) });
    // Something of the page that did not load, which only passes by on its way down.
    else if (target !== window) tell("problem", { kind: "missing", text: String(target?.src || target?.href || "") });
  }, true);
  addEventListener("unhandledrejection", ({ reason }) => tell("problem", { kind: "script", text: String(reason) }));
  // Another site would not let itself be shown in here.
  addEventListener("click", ({ target }) => {
    const link = target instanceof Element && target.closest("a[href]");
    if (link && /^https?:/.test(link.href) && new URL(link.href).host !== location.host) link.target = "_blank";
  }, true);
  addEventListener("DOMContentLoaded", () => tell("ready"));
}
