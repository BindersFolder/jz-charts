// Shown while the engine starts. If it couldn't start, the app opens this page with
// #error=<message> and the message is shown here.
const h = location.hash.startsWith("#error=") ? decodeURIComponent(location.hash.slice(7)) : "";
if (h) {
  const p = document.getElementById("msg");
  p.textContent = "Quant Terminal RS couldn't start: " + h;
  p.className = "error";
}
