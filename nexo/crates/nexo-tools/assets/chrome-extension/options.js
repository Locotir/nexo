"use strict";

const KEY = "allowAllTabs";
const box = document.getElementById("all");

chrome.storage.local.get(KEY).then((got) => {
  box.checked = got[KEY] === true;
});
box.addEventListener("change", () => {
  chrome.storage.local.set({ [KEY]: box.checked });
});
