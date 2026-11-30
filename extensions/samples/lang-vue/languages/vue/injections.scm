; <script lang="ts">, <style lang="scss">: the language the block names.
((script_element
   (start_tag
     (attribute
       (attribute_name) @_lang
       (quoted_attribute_value (attribute_value) @injection.language)))
   (raw_text) @injection.content)
  (#eq? @_lang "lang"))

((style_element
   (start_tag
     (attribute
       (attribute_name) @_lang
       (quoted_attribute_value (attribute_value) @injection.language)))
   (raw_text) @injection.content)
  (#eq? @_lang "lang"))

; Blocks without lang: JavaScript and CSS.
((script_element
   (start_tag) @_start
   (raw_text) @injection.content)
  (#not-match? @_start "lang=")
  (#set! injection.language "javascript"))

((style_element
   (start_tag) @_start
   (raw_text) @injection.content)
  (#not-match? @_start "lang=")
  (#set! injection.language "css"))
