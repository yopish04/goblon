// Small illustrations for the start page: what each print type makes. Drawn with the
// theme's colours (CSS variables), so they suit the light and the dark theme.

/** DTF: a film sheet with a halftone gradient, dots on a rotated grid as printed */
export function ArtDtf() {
  const dots = []
  const step = 11
  const a = (22.5 * Math.PI) / 180
  const [c, sn] = [Math.cos(a), Math.sin(a)]
  for (let i = -14; i <= 26; i++) {
    for (let j = -14; j <= 18; j++) {
      const x = 40 + i * step * c - j * step * sn
      const y = 18 + i * step * sn + j * step * c
      if (x < 46 || x > 214 || y < 22 || y > 104) continue
      // tone: dark at the left, light at the right, a soft wave along the height
      const t = Math.min(1, Math.max(0, (x - 46) / 168 + 0.12 * Math.sin((y - 22) / 13)))
      const r = 4.6 * Math.sqrt(1 - t)
      if (r > 0.45) dots.push(<circle key={`${i},${j}`} cx={x.toFixed(1)} cy={y.toFixed(1)} r={r.toFixed(2)} />)
    }
  }
  return (
    <svg className="homeart" viewBox="0 0 260 126" aria-hidden="true">
      <defs>
        <linearGradient id="art-g" x1="0" y1="0" x2="1" y2="1">
          <stop offset="0" stopColor="#b7ff72" />
          <stop offset="1" stopColor="#36d6ff" />
        </linearGradient>
        <clipPath id="art-film"><rect x="40" y="14" width="180" height="98" rx="8" /></clipPath>
      </defs>
      <rect x="44" y="18" width="180" height="98" rx="8" style={{ fill: 'var(--shadow)', opacity: 0.35 }} />
      <rect x="40" y="14" width="180" height="98" rx="8" style={{ fill: 'var(--art-film)', stroke: 'var(--line-hover)' }} />
      <g clipPath="url(#art-film)" fill="url(#art-g)">{dots}</g>
    </svg>
  )
}

/** sablon: one film per ink, fanned out like on the light table, registration marks on each */
export function ArtSablon() {
  const W = 84
  const H = 86
  const film = (x, y, rot, ink, shape, key) => (
    <g key={key} transform={`translate(${x} ${y}) rotate(${rot} ${W / 2} ${H / 2})`}>
      <rect width={W} height={H} rx="7" style={{ fill: 'var(--art-film)', stroke: 'var(--line-hover)' }} />
      {shape(ink)}
      {[[9, 9], [W - 9, 9], [9, H - 9], [W - 9, H - 9]].map(([cx, cy]) => (
        <g key={`${cx},${cy}`} style={{ stroke: 'var(--muted)' }} strokeWidth="1" fill="none">
          <circle cx={cx} cy={cy} r="3" />
          <path d={`M${cx - 5} ${cy}h10M${cx} ${cy - 5}v10`} />
        </g>
      ))}
    </g>
  )
  const band = (ink) => <path d="M16 56c9-13 19-19 26-19s17 6 26 19v8c-9-11-19-16-26-16s-17 5-26 16z" fill={ink} />
  const circle = (ink) => <circle cx="42" cy="43" r="19" fill={ink} />
  const star = (ink) => <path d="M42 21l6.3 13.6 14.9 1.7-11.1 10.1 3 14.7L42 53.6l-13.1 7.5 3-14.7-11.1-10.1 14.9-1.7z" fill={ink} />
  return (
    <svg className="homeart" viewBox="0 0 260 126" aria-hidden="true">
      {film(26, 24, -7, '#2f6fd6', band, 'b')}
      {film(88, 18, 0, '#f2c230', circle, 'y')}
      {film(150, 24, 7, '#e2342e', star, 'r')}
    </svg>
  )
}
