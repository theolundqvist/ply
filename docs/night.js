const header = document.querySelector('header')
const sky = header.querySelector('.sky')
const lake = sky.querySelector('.lake')
const canvas = sky.querySelector('canvas')
const ctx = canvas.getContext('2d')
const reduced = matchMedia('(prefers-reduced-motion: reduce)')
const { width, height } = canvas
const beam = ctx.createLinearGradient(0, -110, 0, 18)
beam.addColorStop(0, '#318aff00')
beam.addColorStop(.55, '#20efac66')
beam.addColorStop(.79, '#50ffbbac')
beam.addColorStop(.86, '#94ffdfdf')
beam.addColorStop(1, '#05bbff00')
const stars = Array.from({ length: 68 }, () => [Math.random() * width | 0, Math.random() * height * .64 | 0])
const trail = []
let x = .5, y = .5, targetX = x, targetY = y
let frame, visible, last = 0, touched = -Infinity, splash = -Infinity
let comet = { born: -Infinity }

function aurora(now, strength) {
  const phase = now / 2600
  const wave = (now - comet.born) / 1800
  ctx.fillStyle = beam
  for (let i = 0; i < width; i++) {
    const u = i / width
    const pull = strength * Math.exp(-32 * (u - x) ** 2)
    const flash = wave < 1 ? (1 - wave) * Math.exp(-145 * (Math.abs(u - comet.x) - wave) ** 2) : 0
    const crest = .36 + .17 * Math.sin(6 * u - 1.3 + .5 * Math.sin(phase)) + .07 * Math.cos(15 * u + phase)
    const bend = crest + (y - crest) * pull + .035 * Math.sin(u * 35 - phase * 2) - .16 * flash
    const shimmer = .74 + .15 * Math.sin(97 * i) + .1 * Math.cos(73 * u + phase)
    const edge = (2 * u - 1) ** 2
    ctx.globalAlpha = Math.min(1, shimmer * (.09 + .47 * edge + .79 * pull + flash))
    ctx.setTransform(1, 0, 0, 1, i, Math.round(height * bend))
    ctx.fillRect(0, -110, 1, 128)
  }
  ctx.resetTransform()
}

function starlight(now) {
  ctx.fillStyle = '#e6fff7'
  stars.forEach(([a, b], i) => {
    ctx.globalAlpha = (.5 + .5 * Math.sin(i + now / 900)) ** 4
    ctx.fillRect(a, b, 1, 1)
  })
  while (trail.length && now - trail[0].born > 1050) trail.shift()
  ctx.strokeStyle = '#acffea'
  ctx.lineWidth = .55
  trail.forEach((point, i) => {
    const previous = trail[i - 1]
    ctx.globalAlpha = Math.min(1, 1 - (now - point.born) / 1050)
    ctx.fillRect(point.x - 1, point.y - 1, 2, 2)
    if (previous && Math.hypot(previous.x - point.x, previous.y - point.y) < 70) {
      ctx.globalAlpha *= .7
      ctx.beginPath()
      ctx.moveTo(previous.x, previous.y)
      ctx.lineTo(point.x, point.y)
      ctx.stroke()
    }
  })
  const t = (now - comet.born) / 1450
  if (t >= 1) return
  const direction = comet.x < .5 ? 1 : -1
  for (let i = 0; i < 80; i++) {
    const p = t - i / 440
    if (p < 0) break
    const a = Math.round(width * (comet.x + direction * .62 * p))
    const b = Math.round(height * (comet.y * (1 - p) + .16 * p - .17 * Math.sin(Math.PI * p)))
    ctx.globalAlpha = (1 - p) * (1 - i / 80)
    ctx.fillStyle = i < 6 ? '#fffed7' : '#70ffd4'
    ctx.fillRect(a, b, 3, i < 6 ? 2 : 1)
  }
}

function draw(now) {
  frame = requestAnimationFrame(draw)
  const strength = Math.max(0, Math.min(1, (2400 - (now - touched)) / 1600))
  if (now - last < (strength ? 15 : 80)) return
  const step = 1 - Math.exp(-(now - last) / 110)
  last = now
  x += (targetX - x) * step
  y += (targetY - y) * step
  if (strength) {
    const pan = (.5 - x) * strength
    sky.style.setProperty('--far', `${pan * 1.6}%`)
    sky.style.setProperty('--near', `${pan * 3.5}%`)
    sky.style.setProperty('--rise', `${(.5 - y) * strength * 1.7}%`)
  } else if (sky.hasAttribute('style')) {
    sky.removeAttribute('style')
  }
  ctx.clearRect(0, 0, width, height)
  aurora(now, strength)
  starlight(now)
}

function ripple(x, y, delay) {
  const ring = document.createElement('i')
  ring.style.left = `${x * 100}%`
  ring.style.top = `${y * 100}%`
  ring.style.animationDelay = `${delay}ms`
  ring.onanimationend = () => ring.remove()
  lake.append(ring)
}

function interact(event) {
  if (reduced.matches || !event.isPrimary || event.target.closest('a')) return
  const press = event.type === 'pointerdown'
  if (!press && !event.movementX && !event.movementY) return
  const bounds = canvas.getBoundingClientRect()
  targetX = (event.clientX - bounds.left) / bounds.width
  targetY = Math.min(.95, (event.clientY - bounds.top) / bounds.height)
  touched = performance.now()
  if (press) comet = { born: touched, x: targetX, y: targetY }
  const a = Math.round(targetX * width), b = Math.round(targetY * height)
  const prev = trail.at(-1)
  if (!prev || Math.hypot(a - prev.x, b - prev.y) > 15) {
    trail.push({ x: a, y: b, born: touched })
    if (trail.length > 12) trail.shift()
  }
  const water = lake.getBoundingClientRect()
  const depth = (event.clientY - water.top) / water.height
  if (press || (depth > 0 && touched - splash > 160)) {
    splash = touched
    const across = Math.max(.38, Math.min(.62, (event.clientX - water.left) / water.width))
    const at = depth > 0 ? depth : .08
    ripple(across, at, 0)
    if (press) ripple(across, at, 260)
  }
}

function update() {
  cancelAnimationFrame(frame)
  if (visible && !reduced.matches) {
    frame = requestAnimationFrame(draw)
  } else {
    touched = comet.born = -Infinity
    trail.length = 0
    sky.removeAttribute('style')
    ctx.clearRect(0, 0, width, height)
    lake.replaceChildren()
  }
}

new IntersectionObserver(([entry]) => {
  visible = entry.isIntersecting
  update()
}).observe(header)
reduced.addEventListener('change', update)
header.addEventListener('pointermove', interact)
header.addEventListener('pointerdown', interact)
