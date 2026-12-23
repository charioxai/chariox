// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Compact EN + ES word frequencies and character n-gram language model built lazily on first access.
// Zero external dependencies; keeps the lazy keyboard chunk lean while powering both next-letter
// probability hit zones and last-word autocorrect / Spanish accent restoration.

import type { KeyboardLang } from "./layouts.js"

// High-frequency English vocabulary ordered roughly by everyday + Chariox phone usage rank.
const EN_WORDS_RAW = (
  "the be to of and a in that have i it for not on with he as you do at this but his by from they we say her she or an will my one all would there their what so up out if about who get which go me when make can like time no just him know take people into year your good some could them see other than then now look only come its over think also back after use two how our work first well way even new want because any these give day most us "
  + "is are was were been being am had has did does doing done should would could might must shall may let need feel try leave call keep put mean become show seem help talk turn start run move live believe hold bring happen write provide sit stand lose pay meet include continue set learn change lead understand watch follow stop create speak read allow add spend grow open walk win offer remember love consider appear buy wait serve die send expect build stay fall cut reach kill remain suggest raise pass sell require report decide pull "
  + "hello hi hey yes yeah ok okay sure thanks thank please sorry great fine nice cool awesome perfect done ready wait hold check look test fix ship push pull merge commit branch build deploy run start stop close open save delete edit copy paste send reply call text message mail email inbox phone screen keyboard touch tap swipe scroll voice talk mic audio sound wifi battery lock pin settings apps room agent model prompt assistant browser search file folder project task plan note list status error bug issue latency speed fast slow smooth clean clear simple work working today tonight tomorrow morning afternoon evening night week month hour minute second right left top bottom back next last first more less much many very really still already always never sometimes often soon later again here there where why how what when who "
  + "handle that web now handle that late web now let me check this looks good can you please send the update when you are ready ill be there in five minutes on my way see you soon sounds good got it makes sense no worries all set let us know what do you think we should test this on the phone right away typing feels much faster and cleaner now accuracy matters as much as delay simple is fine "
  + "dont cant wont didnt doesnt isnt arent wasnt werent havent hasnt wouldnt couldnt shouldnt im ive id youve youre youd theyve theyre weve were hes shes thats whats theres heres lets"
)

// High-frequency Spanish vocabulary (with proper accents and ñ) ordered by everyday + Chariox usage.
const ES_WORDS_RAW = (
  "de la que el en y a los se del las un por con no una su para es al lo como más o pero sus le ya fue este ha sí porque esta son entre está cuando muy sin sobre ser tiene también me hasta hay donde han quien están estado desde todo nos durante estados todos uno les ni contra otros fueron ese eso había ante ellos e esto mí antes algunos qué unos yo otro otras otra él tanto esa estos mucho quienes nada muchos cual sea poco ella estar haber estas estaba estamos algunas algo nosotros "
  + "hola buenos días tardes noches gracias por favor perdón disculpa vale claro perfecto genial bien mal mejor peor mucho poco más menos muy sí no nunca siempre ahora luego después antes hoy mañana ayer pronto tarde aquí allí donde cuando como qué quién cuál cuánto por qué "
  + "hacer poder decir ir ver dar saber querer llegar pasar deber poner parecer quedar creer hablar llevar dejar seguir encontrar llamar venir pensar salir volver tomar conocer vivir sentir tratar mirar contar empezar esperar buscar existir entrar trabajar escribir perder producir ocurrir entender pedir recibir recordar terminar permitir aparecer conseguir comenzar servir sacar necesitar mantener resultar leer caer cambiar presentar crear abrir considerar oír acabar convertir ganar formar traer partir morir aceptar realizar suponer comprender lograr explicar preguntar tocar reconocer estudiar alcanzar nacer dirigir correr utilizar pagar ayudar gustar jugar escuchar cumplir ofrecer descubrir levantar intentar usar enviar responder llamar mensaje correo teléfono pantalla teclado tocar pulsar escribir rápido lento fácil difícil limpio claro simple funciona bien listo hecho prueba cambiar arreglar "
  + "teléfono móvil cámara wifi batería bloqueo código ajustes aplicaciones sala agente modelo asistente navegador buscar archivo carpeta proyecto tarea nota lista estado error fallo latencia velocidad precisión corrección espacio acento idioma español inglés mañana también después además aquí así todavía página número código rápido fácil último próximo único público música cámara médico vídeo sábado miércoles difícil útil "
  + "puedes revisar esto ahora mismo creo que funciona mucho mejor así avísame cuando estés listo nos vemos mañana por la mañana gracias por todo voy en camino un momento ya está listo todo bien sin problema qué tal cómo estás"
)

// Unambiguous accent restorations for Spanish (only words where the unaccented form is never another standard word).
export const ES_ACCENT_RESTORE: Readonly<Record<string, string>> = {
  tambien: "también",
  manana: "mañana",
  despues: "después",
  ademas: "además",
  aqui: "aquí",
  asi: "así",
  todavia: "todavía",
  pagina: "página",
  telefono: "teléfono",
  movil: "móvil",
  camara: "cámara",
  bateria: "batería",
  codigo: "código",
  rapido: "rápido",
  rapida: "rápida",
  facil: "fácil",
  dificil: "difícil",
  ultimo: "último",
  ultima: "última",
  proximo: "próximo",
  proxima: "próxima",
  unico: "único",
  unica: "única",
  publico: "público",
  musica: "música",
  medico: "médico",
  sabado: "sábado",
  miercoles: "miércoles",
  util: "útil",
  perdon: "perdón",
  espanol: "español",
  ingles: "inglés",
  estan: "están",
  dias: "días",
  numero: "número",
  precision: "precisión",
  correccion: "corrección",
  avisame: "avísame",
  nino: "niño",
  nina: "niña",
  ano: "año",
  anos: "años",
  senor: "señor",
  senora: "señora",
  pequeno: "pequeño",
  pequena: "pequeña",
  sueno: "sueño",
  diseno: "diseño",
}

// Common English contraction / typo shortcuts.
export const EN_DIRECT_FIX: Readonly<Record<string, string>> = {
  teh: "the",
  hte: "the",
  taht: "that",
  tht: "that",
  wiht: "with",
  wtih: "with",
  adn: "and",
  nad: "and",
  thsi: "this",
  tihs: "this",
  waht: "what",
  whta: "what",
  jsut: "just",
  becuase: "because",
  recieve: "receive",
  seperate: "separate",
  definately: "definitely",
  occured: "occurred",
  untill: "until",
  dont: "don't",
  cant: "can't",
  wont: "won't",
  didnt: "didn't",
  doesnt: "doesn't",
  isnt: "isn't",
  arent: "aren't",
  wasnt: "wasn't",
  werent: "weren't",
  havent: "haven't",
  hasnt: "hasn't",
  wouldnt: "wouldn't",
  couldnt: "couldn't",
  shouldnt: "shouldn't",
  im: "I'm",
  ive: "I've",
  youre: "you're",
  theyre: "they're",
  thats: "that's",
  whats: "what's",
  theres: "there's",
  heres: "here's",
}

interface DictionaryWord {
  readonly word: string
  readonly keys: string
  readonly weight: number
}

export interface LangModel {
  readonly lang: KeyboardLang
  readonly words: ReadonlyMap<string, DictionaryWord>
  /** Normalized ASCII fold -> canonical accented word(s). */
  readonly folded: ReadonlyMap<string, string>
  /** Character 1-gram, 2-gram, and 3-gram continuation maps (context -> nextChar -> log-weight). */
  readonly nextFrom2: ReadonlyMap<string, ReadonlyMap<string, number>>
  readonly nextFrom1: ReadonlyMap<string, ReadonlyMap<string, number>>
  readonly startFreq: ReadonlyMap<string, number>
  /** Word-prefix -> probability that the word ends right here (Space prior). */
  readonly wordEndCounts: ReadonlyMap<string, { readonly end: number; readonly cont: number }>
  /** Sorted word list for fast prefix lookup. */
  readonly wordList: readonly DictionaryWord[]
}

export function foldAccents(word: string): string {
  return word
    .toLowerCase()
    .replace(/[áàäâã]/g, "a")
    .replace(/[éèëê]/g, "e")
    .replace(/[íìïî]/g, "i")
    .replace(/[óòöôõ]/g, "o")
    .replace(/[úùüû]/g, "u")
    .replace(/ç/g, "c")
}

function addCount(table: Map<string, Map<string, number>>, ctx: string, ch: string, weight: number): void {
  let row = table.get(ctx)
  if (!row) {
    row = new Map()
    table.set(ctx, row)
  }
  row.set(ch, (row.get(ch) ?? 0) + weight)
}

function normalizeRows(raw: Map<string, Map<string, number>>): Map<string, Map<string, number>> {
  const out = new Map<string, Map<string, number>>()
  for (const [ctx, counts] of raw) {
    let total = 0
    for (const v of counts.values()) total += v
    const probs = new Map<string, number>()
    for (const [ch, v] of counts) probs.set(ch, v / total)
    out.set(ctx, probs)
  }
  return out
}

function buildModel(lang: KeyboardLang): LangModel {
  const tokens = (lang === "es" ? ES_WORDS_RAW : EN_WORDS_RAW).split(/\s+/).filter(Boolean)
  const weights = new Map<string, number>()
  const folded = new Map<string, string>()
  const raw2 = new Map<string, Map<string, number>>()
  const raw1 = new Map<string, Map<string, number>>()
  const rawStart = new Map<string, number>()
  const endCounts = new Map<string, { end: number; cont: number }>()

  tokens.forEach((rawWord, idx) => {
    const w = rawWord.toLowerCase()
    // Zipf-like decaying frequency weight by position so top everyday words dominate hit zones.
    const weight = 100 / (idx + 8)
    const prev = weights.get(w) ?? 0
    weights.set(w, prev + weight)
    const f = foldAccents(w)
    if (!folded.has(f)) folded.set(f, w)
  })

  // Also ensure direct-fix targets are in the vocabulary.
  if (lang === "es") {
    for (const target of Object.values(ES_ACCENT_RESTORE)) {
      if (!weights.has(target)) weights.set(target, 0.8)
      const f = foldAccents(target)
      if (!folded.has(f)) folded.set(f, target)
    }
  } else {
    for (const target of Object.values(EN_DIRECT_FIX)) {
      const lower = target.toLowerCase()
      if (!weights.has(lower)) weights.set(lower, 0.8)
    }
  }

  const words = new Map<string, DictionaryWord>()
  let startTotal = 0
  for (const [word, weight] of weights) {
    // Use keyboard-key characters (strip accents to base letter except ñ in ES).
    const keys = foldAccents(word)
    words.set(word, { word, keys, weight })
    if (!keys.length) continue
    rawStart.set(keys[0]!, (rawStart.get(keys[0]!) ?? 0) + weight)
    startTotal += weight
    for (let i = 0; i < keys.length; i++) {
      const ch = keys[i]!
      if (i >= 1) addCount(raw1, keys[i - 1]!, ch, weight)
      if (i >= 2) addCount(raw2, keys.slice(i - 2, i), ch, weight)
      const prefix = keys.slice(0, i + 1)
      let entry = endCounts.get(prefix)
      if (!entry) {
        entry = { end: 0, cont: 0 }
        endCounts.set(prefix, entry)
      }
      if (i === keys.length - 1) entry.end += weight
      else entry.cont += weight
    }
  }

  const startFreq = new Map<string, number>()
  for (const [ch, v] of rawStart) startFreq.set(ch, v / Math.max(1, startTotal))

  const wordList = [...words.values()].sort((a, b) => b.weight - a.weight)

  return {
    lang,
    words,
    folded,
    nextFrom2: normalizeRows(raw2),
    nextFrom1: normalizeRows(raw1),
    startFreq,
    wordEndCounts: endCounts,
    wordList,
  }
}

const MODELS: Partial<Record<KeyboardLang, LangModel>> = {}

export function getLangModel(lang: KeyboardLang): LangModel {
  let model = MODELS[lang]
  if (!model) {
    model = buildModel(lang)
    MODELS[lang] = model
  }
  return model
}

/**
 * Estimated probability P(nextChar | prefix, lang) in [0..1] for next-letter-probability hit zones.
 * Smoothly blends trigram, bigram, and unigram distributions, and uses word-completion statistics for Space (" ").
 */
export function nextCharProbability(prefix: string, candidate: string, lang: KeyboardLang): number {
  const model = getLangModel(lang)
  const cleanPrefix = foldAccents(prefix).replace(/[^a-zñ]/g, "")
  if (candidate === " ") {
    if (!cleanPrefix.length) return 0.02
    const stats = model.wordEndCounts.get(cleanPrefix)
    if (!stats) return cleanPrefix.length >= 4 ? 0.35 : 0.08
    const total = stats.end + stats.cont
    return total > 0 ? Math.min(0.92, Math.max(0.05, stats.end / total)) : 0.1
  }
  const ch = foldAccents(candidate)
  if (!/^[a-zñ]$/.test(ch)) return 0.03
  if (!cleanPrefix.length) return model.startFreq.get(ch) ?? 0.01

  // If the exact prefix + candidate extends a known word, give it a clear vocabulary continuation signal.
  const ext = cleanPrefix + ch
  const extStats = model.wordEndCounts.get(ext)
  const curStats = model.wordEndCounts.get(cleanPrefix)
  let lexProb = 0
  if (extStats && curStats && curStats.cont > 0) {
    lexProb = Math.min(1, (extStats.end + extStats.cont) / curStats.cont)
  }

  const p2 = cleanPrefix.length >= 2 ? (model.nextFrom2.get(cleanPrefix.slice(-2))?.get(ch) ?? 0) : 0
  const p1 = model.nextFrom1.get(cleanPrefix.slice(-1))?.get(ch) ?? 0
  if (lexProb > 0) return Math.min(0.95, 0.55 * lexProb + 0.30 * p2 + 0.15 * p1)
  if (cleanPrefix.length >= 2) return Math.max(0.004, 0.65 * p2 + 0.35 * p1)
  return Math.max(0.004, p1)
}
