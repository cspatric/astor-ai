// An empty page, that becomes the one that is being written, piece by piece. It
// goes along with the end of it, until the person takes it somewhere else.
let isFollowing = true;
const behavior = matchMedia("(prefers-reduced-motion: reduce)").matches ? "instant" : "smooth";
function receive({ source, data }) {
  if (source !== parent || data?.astor !== "write") return;
  if (data.begins) {
    document.open();
    // Opening it took all of these away.
    addEventListener("message", receive);
    for (const move of ["wheel", "touchmove", "pointerdown", "keydown"]) {
      addEventListener(move, () => (isFollowing = false), { capture: true, passive: true });
    }
    accompany({ isMoving: () => isFollowing });
  }
  document.write(data.html);
  if (data.ends) document.close();
  if (!isFollowing) return;
  // Whole, it is seen from its beginning.
  const top = data.ends ? 0 : document.documentElement.scrollHeight - innerHeight;
  if (Math.abs(top - scrollY) > 24) scrollTo({ top, behavior });
}
addEventListener("message", receive);
parent.postMessage({ astor: "stage" }, "*");
