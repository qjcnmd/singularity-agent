export const SKY_TILE = 220

function tiledRidgePath(points: readonly [readonly [number, number], ...(readonly [number, number])[]]): string {
  const [first, ...rest] = points
  const segs: string[] = [`M 0 21 V ${first[1]}`]
  for (let tile = 0; tile < 3; tile++) {
    const ox = tile * SKY_TILE
    for (const [x, y] of rest) segs.push(`L ${ox + x} ${y}`)
  }
  segs.push('V 21 Z')
  return segs.join(' ')
}

function tiledCloudPath(puffs: string, startY: number): string {
  let d = `M 0 21 V ${startY}`
  for (let tile = 0; tile < 3; tile++) {
    const ox = tile * SKY_TILE
    d += ' ' + puffs.replace(/X(\d+(?:\.\d+)?)/g, (_, n: string) => String(ox + Number(n)))
  }
  return d + ' V 21 Z'
}

export const FAR_MOUNTAIN_D = tiledRidgePath([
  [0, 14], [24, 10], [50, 13], [78, 8], [108, 13], [136, 9.5], [166, 13.5], [194, 9], [220, 14],
])
export const NEAR_MOUNTAIN_D = tiledRidgePath([
  [0, 16.5], [18, 11.5], [38, 15.5], [62, 8.5], [88, 15.5], [114, 10.5], [142, 16], [170, 7.8], [196, 14.5], [220, 16.5],
])
export const FAR_CLOUD_D = tiledCloudPath(
  'C X10 16 X15 10.5 X26 10.5 C X34 10.5 X39 5.5 X51 6 C X62 6.5 X67 11.5 X78 12.5 C X88 13.5 X94 15 X106 15 C X118 15 X124 9.5 X136 9.5 C X146 9.5 X152 5 X165 6 C X177 7 X182 12 X194 13.5 C X204 14.8 X212 16 X220 16',
  16,
)
export const NEAR_CLOUD_D = tiledCloudPath(
  'C X12 17 X18 12 X30 12.5 C X40 13 X46 8 X60 8.5 C X72 9 X78 14 X92 15 C X104 16 X112 11.5 X126 11.5 C X138 11.5 X144 7.5 X158 8 C X170 8.5 X176 13.5 X190 14.5 C X202 15.5 X210 17 X220 17',
  17,
)
