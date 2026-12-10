// own file, not inline: the page's Content-Security-Policy allows no inline script
document.documentElement.dataset.theme = localStorage.getItem("theme") || "dark";
