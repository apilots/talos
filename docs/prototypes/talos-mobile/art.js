// Geometry from Talos' avatar-options.ts, with a raised rim and side lighting.
const shapes = [
  'M24 4a20 20 0 1 1 0 40 20 20 0 0 1 0-40Z',
  'M24 9C39-2 51 17 39 26c8 15-13 25-21 13C1 43-4 20 11 17 9 6 18 3 24 9Z',
  'M5 25a19 19 0 0 1 38 0v12q0 6-6 6H11q-6 0-6-6Z',
  'M24 4c7 0 7 9 12 11s10 1 10 8-8 8-11 13-4 10-11 10-8-8-13-11S2 31 2 24s8-8 11-13 4-7 11-7Z',
  'M18 5h12a12 12 0 0 1 12 12v14a12 12 0 0 1-12 12H18A12 12 0 0 1 6 31V17A12 12 0 0 1 18 5Z',
  'M15 5h18l13 19-13 19H15L2 24Z'
];
const tints = [
  ['#9ee6ff','#478dff','#175af3','#1744bf'],
  ['#ffe8a7','#ffae42','#ff8023','#d95315'],
  ['#b9ffdb','#33d3af','#04ae99','#047977'],
  ['#ebd5ff','#b28aff','#8555ec','#6637bf'],
  ['#ffd2cc','#ff848f','#f35264','#c72e50'],
  ['#c2d1e5','#536176','#2d384e','#192032']
];
let serial = 0;
function face(color, size, shape = color, turn = 0) {
  const id = 'bot' + serial++;
  const [shine, mid, base, edge] = tints[color];
  const path = shapes[shape];
  return `<svg aria-hidden="true" width="${size}" height="${size}" viewBox="0 0 48 48" class="face">
    <defs>
      <radialGradient id="${id}" cx="32%" cy="17%" r="87%">
        <stop stop-color="${shine}"/><stop offset=".43" stop-color="${mid}"/>
        <stop offset=".85" stop-color="${base}"/><stop offset="1" stop-color="${mid}"/>
      </radialGradient>
      <linearGradient id="${id}r" x2="0" y2="1"><stop stop-color="white" stop-opacity=".8"/><stop offset=".5" stop-color="white" stop-opacity="0"/><stop offset="1" stop-color="${edge}" stop-opacity=".45"/></linearGradient>
    </defs>
    <g transform="rotate(${turn} 24 24)">
      <path d="${path}" transform="translate(.4 1.5)" fill="${edge}"/>
      <path d="${path}" fill="url(#${id})" stroke="url(#${id}r)" stroke-width=".9"/>
      <g transform="translate(${turn ? -2 : 0} 0)">
        <path d="M19 20v7.6M29 20v7.6" stroke="${edge}" stroke-width="5.6" stroke-linecap="round" opacity=".25"/>
        <path d="M19 19.5v7.6M29 19.5v7.6" stroke="white" stroke-width="4.6" stroke-linecap="round"/>
      </g>
    </g>
  </svg>`;
}
