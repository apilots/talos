import { clamp, mix } from "./avatar-materials";
import type { Pose } from "./avatar-motion";

type Context = CanvasRenderingContext2D;
const orange = "#ef913e";
const white = "#fff";
const black = "#08080a";
const grey = "#ededf0";

const paths = new Map<string, Path2D>();
// Only the fixed hair and face contours are cached. Lids and lips move every frame.
function layer(c: Context, d: string, fill = black, stroke = 0) {
  let path = paths.get(d);
  if (!path) {
    path = new Path2D(d);
    paths.set(d, path);
  }
  c.fillStyle = fill;
  c.fill(path);
  if (stroke) {
    c.lineWidth = stroke;
    c.strokeStyle = black;
    c.stroke(path);
  }
}

// Draw one half of the long hair and one ear in the original icon's 1024-unit space.
function longHair(c: Context, swing: number) {
  c.save();
  c.translate(254, 603);
  c.rotate(swing);
  c.translate(-254, -603);
  layer(c, "M208 416 C210 635 196 748 119 849 Q64 945 131 988 Q77 931 189 789 Q124 913 139 976 Q240 1025 393 969 L520 908 L518 656Z", grey, 9);
  layer(c, "M296 676 Q334 896 278 963 L434 922 L515 887 L515 764Z M261 694 Q226 844 186 992 L249 994Z", "#bdbcc2");
  c.restore();
}

function ear(c: Context, angle: number) {
  c.save();
  c.translate(307, 289);
  c.rotate(angle);
  c.translate(-307, -289);
  layer(c, "M244 349 L224 298 L236 303 C211 216 218 59 252 81 Q303 110 405 207", grey, 9);
  layer(c, "M242 101 Q285 136 337 253 Q309 169 242 101");
  layer(c, "M310 197 Q291 184 266 179 Q272 206 283 221 Q266 221 252 231 L272 245 Q257 258 251 275 L276 273 L265 305 L302 294 L325 264 L315 249 L335 254Z", white, 4);
  c.restore();
}

function eye(c: Context, p: Pose, side: number, x: number, y: number, small: boolean) {
  const [left, right, lift, slope, smile, , asymmetry] = p.expression.features;
  const open = (side < 0 ? left : right) * (1 - p.blink);
  c.save();
  c.translate(514 + side * 111, 622);
  c.scale(-side * (small ? 1.18 : 1.05), small ? 1.22 : 1.06);
  c.save();
  c.translate(-18, -116 - 2 * (lift - side * asymmetry));
  c.rotate(slope);
  layer(c, "M-56 20 Q-12 -22 51 3 Q-13 -4 -56 20");
  c.restore();
  const closed = 49 - Math.max(0, smile) * 99;
  const top = mix(closed, -78, open);
  const corner = 16 - 18 * open;
  const lid = new Path2D();
  lid.moveTo(-72, corner);
  lid.bezierCurveTo(-59, top, 23, top, 40, mix(17, -31, open));
  const opening = new Path2D(lid);
  opening.lineTo(58, 82);
  opening.lineTo(-73, 82);
  c.save();
  c.clip(opening);
  c.translate(-side * x, y + 1);
  c.scale(-side * (small ? 1.17 : 1), open);
  c.beginPath();
  c.ellipse(0, 0, 38, 55, 0, 0, Math.PI * 2);
  c.fillStyle = black;
  c.fill();
  layer(c, "M-23 13 Q-20 5 -15 12 Q0 39 14 12 Q21 5 23 17 Q24 44 0 48 Q-23 46 -23 13", white);
  c.fillStyle = white;
  c.beginPath();
  c.ellipse(-15, -22, small ? 15 : 11, 12, 0.3, 0, Math.PI * 2);
  if (smile > 0.9) {
    c.moveTo(23, -8);
    c.arc(16, -8, 7, 0, Math.PI * 2);
  }
  c.fill();
  c.restore();
  c.strokeStyle = black;
  c.lineWidth = small ? 21 : 15;
  c.stroke(lid);
  if (!small && open > 0.8) {
    layer(c, "M-6 -68 Q17 -74 37 -54 Q20 -66 -6 -68");
  }
  c.translate(-72, corner);
  layer(c, "M-7 0 Q-4 13 9 24 Q4 8 18 -20 L6 -21Z");
  c.restore();
}

function fringe(c: Context, cat: boolean, sway: number) {
  const hair = cat ? grey : white;
  c.save();
  c.translate(512, 328);
  c.rotate(sway);
  c.translate(-512, -328);
  layer(c, "M443 305 Q395 432 496 575 L477 511 Q526 591 565 603 L556 551 Q595 456 575 350 L584 404 Q639 493 716 581 Q719 464 673 390 Q760 554 678 714 Q739 698 777 621 Q779 666 771 698 Q809 659 815 602 Q827 629 823 673 Q868 616 836 526 Q866 537 891 522 Q839 507 806 423 Q786 355 711 262 L622 227 Q505 152 403 213 Q289 278 234 394 Q194 473 136 484 Q169 504 201 486 Q153 587 205 659 Q205 614 217 590 Q229 642 260 672 L259 628 Q305 703 358 712 Q285 585 338 398 Q309 520 322 595 Q351 529 421 393", hair);
  c.lineWidth = 7;
  c.strokeStyle = black;
  const temple = cat ? "Q780 338 711 262 M322 262 Q279 293 234 394" : "M234 394";
  const fringeOutline = `M443 305 Q384 453 496 575 L477 511 Q526 591 565 603 L551 474 M556 551 Q595 456 575 350 M584 404 Q639 493 716 581 M673 390 Q760 554 678 714 Q739 698 777 621 Q779 666 771 698 Q809 659 815 602 Q827 629 823 673 Q868 616 836 526 Q866 537 891 522 Q839 507 806 423 ${temple} Q194 473 136 484 Q169 504 201 486 Q153 587 205 659 Q205 614 217 590 Q229 642 260 672 L259 628 Q305 703 358 712 Q271 566 338 398 M323 595 Q351 529 421 393`;
  c.stroke(new Path2D(fringeOutline));
  if (cat) layer(c, "M413 268 Q467 205 481 236 Q465 222 413 268 M607 268 Q557 205 537 236 Q555 222 607 268", "#68676c");
  c.beginPath();
  c.arc(510, 463, 19, 0, Math.PI * 2);
  c.fillStyle = orange;
  c.fill();
  c.beginPath();
  c.arc(510, 463, 9, 0, Math.PI * 2);
  c.fillStyle = white;
  c.fill();
  c.restore();
}

export function drawClassic(c: Context, p: Pose, [gx, gy]: number[], small: boolean, cat: boolean) {
  const scale = c.canvas.width / 1024;
  c.setTransform(scale, 0, 0, scale, 0, 0);
  c.clearRect(0, 0, 1024, 1024);
  c.save();
  c.lineJoin = "round";
  c.lineCap = "round";
  const lean = p.r * (small ? 0.77 : 0.54) + gx * 0.05;
  c.translate(512, 520 + clamp(p.y * 1.7, -53, 36));
  c.rotate(lean);
  c.scale(0.91 - p.s * 0.27, 0.91 + p.s * 0.31);
  c.translate(-512, -532);
  const sides = [-1, 1];
  if (cat) {
    for (const side of sides) {
      c.save();
      if (side > 0) c.transform(-1, 0, 0, 1, 1024, 0);
      longHair(c, lean * side * 0.48);
      c.restore();
    }
  } else {
    layer(c, "M328 601 C176 658 219 805 362 787 L663 787 C806 805 849 658 697 601Z", white, 10);
  }
  layer(c, "M260 977 Q512 799 764 977 Q512 1032 260 977Z", white, 10);
  layer(c, "M406 912 Q404 875 456 879 L568 879 Q627 875 624 914 C617 970 409 970 406 912Z", orange, 9);
  layer(c, "M450 809 Q459 897 433 902 Q511 934 598 902 Q576 887 582 809Z", white, 10);
  if (cat) {
    layer(c, "M189 484 C218 280 353 162 508 180 C701 153 826 335 851 508 L731 669 L295 660Z", grey, 9);
  } else {
    layer(c, "M234 394 C349 105 698 98 806 423 L731 669 L295 660Z", white, 10);
  }
  if (cat) {
    for (const side of sides) {
      c.save();
      if (side > 0) c.transform(-1, 0, 0, 1, 1024, 0);
      ear(c, p.s * 0.88 + lean * side * 0.48);
      layer(c, "M256 628 C262 789 218 909 287 979 Q264 918 270 865 Q297 950 326 998 L385 994 C383 932 347 902 327 698Z", grey, 7);
      c.restore();
    }
  }
  layer(c, "M289 537 Q302 317 513 300 Q735 303 735 551 C733 743 673 792 598 821 Q536 847 514 847 Q484 847 419 820 C310 771 294 705 289 537Z", white, 9);
  const x = clamp(p.dx * 1.18 + gx * 36, -31, 31);
  const y = clamp(p.dy * 0.83 + gy * 20, -18, 18);
  for (const side of sides) eye(c, p, side, x, y, small);
  layer(c, "M512 692 Q519 698 512 704 Q505 698 512 692", black, 2);
  const [, , , , smile, opening] = p.expression.features;
  if (smile > 0.5) {
    c.fillStyle = `rgba(252, 129, 78, ${(smile - 0.5) * 0.82})`;
    for (const side of sides) {
      c.beginPath();
      c.ellipse(514 + side * 115, 710, 34, 14, 0, 0, Math.PI * 2);
      c.fill();
    }
  }
  const curve = smile - 0.27;
  const half = (12 + Math.abs(curve) * 42 + opening * 8) * (small ? 1.35 : 1);
  c.beginPath();
  c.moveTo(514 - half, 759 - curve * 20);
  c.quadraticCurveTo(514, 755 + curve * 47, 514 + half, 759 - curve * 20);
  c.quadraticCurveTo(514, 755 + curve * 47 + opening * 62, 514 - half, 759 - curve * 20);
  c.fillStyle = black;
  c.fill();
  c.strokeStyle = black;
  c.lineWidth = small ? 20 : 6;
  c.stroke();
  if (opening > 0.6 && smile > 0.6) {
    c.save();
    c.clip();
    c.fillStyle = "#ff986c";
    c.beginPath();
    c.ellipse(514, 797, 25, 15, 0, 0, Math.PI * 2);
    c.fill();
    c.restore();
  }
  fringe(c, cat, cat ? lean * 0.17 : 0);
  layer(c, "M566 26 Q554 24 460 124 Q454 134 466 134 L515 134 L495 211 Q494 222 502 212 L580 111 Q584 105 573 105 L533 104 L568 32Z", orange, 7);
  c.restore();
}
