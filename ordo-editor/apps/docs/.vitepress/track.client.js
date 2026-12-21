/**
 * Named analytics events for the docs site, on top of PostHog's automatic page
 * views and clicks. config.mts puts this file in <head> ahead of the PostHog
 * loader, which uses `window.ordoTrack` to label every event.
 *
 * On every event (added in config.mts):
 *   site        'docs'
 *   site_lang   'en' | 'zh', from the path
 *   topic       the part of the product the page is about, from the path:
 *               gateway, guard, quick_start, cli, studio, engine
 *
 * Events sent here:
 *   outbound_click      a link that leaves the docs
 *                       { dest, dest_topic, href, label, area }
 *   copy                a code block's copy button, or a text selection
 *                       { method, code_lang, area, chars, text }
 *   docs_search         a query typed into search, once typing stops { query }
 *   docs_search_result  a search result opened { query, result }
 *
 * On localhost PostHog is not loaded and events go to the console.
 */
(function () {
  var isLocal = /^(localhost|127\.0\.0\.1)$/.test(location.hostname)

  function capture(event, props) {
    if (window.posthog && window.posthog.capture) window.posthog.capture(event, props)
    else if (isLocal) console.debug('[track]', event, props)
  }

  // First match wins. Keep in step with the website's list
  // (src/lib/track.ts in the Ordo-Web repo).
  var TOPICS = [
    [/decision-gateway|jev-routing/, 'gateway'],
    [/\/guard\b/, 'guard'],
    [/quick-start/, 'quick_start'],
    [/rule-packs/, 'rule_packs'],
    [/\/platform\/(cli|mcp)\b/, 'cli'],
    [/\/platform\//, 'studio'],
    [/crates\/ordo-core|\/(guide|api|reference)\//, 'engine'],
  ]

  function topicOf(pathname) {
    for (var i = 0; i < TOPICS.length; i++) {
      if (TOPICS[i][0].test(pathname)) return TOPICS[i][1]
    }
    return undefined
  }

  function langOf(pathname) {
    var match = /(?:^|\/)(en|zh)(?:\/|$)/.exec(pathname)
    return match ? match[1] : undefined
  }

  function destOf(url) {
    var host = url.hostname
    if (host === 'ordoengine.com' || host === 'www.ordoengine.com') return 'web'
    if (host === 'docs.ordoengine.com') return 'docs'
    if (host === 'github.com') return 'github'
    if (host === 'discord.gg' || host === 'discord.com') return 'discord'
    if (host === 'ordo-engine.github.io') return 'playground'
    if (/npmjs\.com$/.test(host)) return 'npm'
    return 'other'
  }

  var AREAS = [
    ['.VPLocalSearchBox', 'search'],
    ['.VPSidebar', 'sidebar'],
    ['.VPNav, .VPLocalNav', 'nav'],
    ['.VPDocAside', 'aside'],
    ['.VPFooter, .VPDocFooter', 'footer'],
    ['.vp-doc', 'content'],
    ['.VPHome', 'home'],
  ]

  function areaOf(el) {
    for (var i = 0; i < AREAS.length; i++) {
      if (el.closest(AREAS[i][0])) return AREAS[i][1]
    }
    return 'page'
  }

  function labelOf(el) {
    var text = (el.textContent || '').replace(/\s+/g, ' ').trim()
    return (text || el.getAttribute('aria-label') || '').slice(0, 60)
  }

  // The latest search query, until a result is opened or it is reported.
  var query = ''
  var queryTimer = 0
  var reported = ''

  function onClick(event) {
    var target = event.target instanceof Element ? event.target : null
    if (!target) return

    // The copy button writes to the clipboard itself, so no `copy` event fires.
    var copyBtn = target.closest('div[class*="language-"] > button.copy')
    if (copyBtn) {
      var block = copyBtn.parentElement
      var code = block.querySelector('pre code')
      var text = code ? code.textContent || '' : ''
      var lang = /language-([\w-]+)/.exec(block.className)
      capture('copy', {
        method: 'button',
        code_lang: lang ? lang[1] : undefined,
        area: areaOf(block),
        chars: text.length,
        text: text.trim().slice(0, 80),
      })
      return
    }

    var link = target.closest('a[href]')
    if (!link) return
    var url
    try {
      url = new URL(link.href)
    } catch (_) {
      return
    }
    if (!/^https?:$/.test(url.protocol)) return

    if (link.closest('.VPLocalSearchBox')) {
      window.clearTimeout(queryTimer)
      capture('docs_search_result', { query: query, result: url.pathname })
      reported = query
      return
    }
    if (url.host === location.host) return
    capture('outbound_click', {
      dest: destOf(url),
      dest_topic: topicOf(url.pathname),
      href: url.origin + url.pathname,
      label: labelOf(link),
      area: areaOf(link),
    })
  }

  function onInput(event) {
    var target = event.target instanceof Element ? event.target : null
    if (!target || !target.closest('.VPLocalSearchBox')) return
    query = (target.value || '').trim().slice(0, 80)
    window.clearTimeout(queryTimer)
    if (query.length < 2) return
    // Report once typing has stopped, so a query is not sent letter by letter.
    queryTimer = window.setTimeout(function () {
      if (query === reported) return
      reported = query
      capture('docs_search', { query: query })
    }, 1500)
  }

  function onCopy() {
    var selection = document.getSelection()
    var text = selection ? selection.toString().trim() : ''
    if (!text) return
    var node = selection.anchorNode
    var el = node instanceof Element ? node : node && node.parentElement
    capture('copy', { method: 'selection', area: el ? areaOf(el) : 'page', chars: text.length, text: text.slice(0, 80) })
  }

  document.addEventListener('click', onClick, true)
  // Middle click opens a link in a new tab and does not fire `click`.
  document.addEventListener('auxclick', function (event) {
    if (event.button === 1) onClick(event)
  }, true)
  document.addEventListener('input', onInput, true)
  document.addEventListener('copy', onCopy)

  window.ordoTrack = { topicOf: topicOf, langOf: langOf }
})()
