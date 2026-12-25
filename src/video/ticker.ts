// A worker that says when to draw the next frame of a recording: the window's
// own timers nearly stop while it cannot be seen.
setInterval(() => postMessage(0), 33);

export {};
