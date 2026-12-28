# frozen_string_literal: true

require "digest"

module Sghtmltopdf
  # Sorts the options of `render pdf: "invoice"` into three groups:
  #
  # * those passed to Rails view rendering (`render_to_string`)
  # * those passed to building the response (`send_data`)
  # * those passed to PDF conversion (`Sghtmltopdf.render`)
  #
  #
  # It is a pure Ruby class with no dependency on Rails, so it can be unit tested without Rails.
  class Renderer
    module RenderToString
      def render_to_string(*args, &block)
        options = args.first.is_a?(Hash) ? args.first : args[1]
        return super unless options.is_a?(Hash) && options.key?(:pdf)

        normalized_args = args.map { |arg| arg.is_a?(Hash) ? arg.dup : arg }
        options = _normalize_args(*normalized_args, &block)
        renderer = Renderer.new(options.delete(:pdf), options, default_name: action_name)
        html = renderer.rendering_view(request&.env) { super(**renderer.render_options, &block) }
        renderer.body_for(html)
      end
    end

    # The keys passed straight to `render_to_string`.
    RAILS_RENDER_KEYS = %i[
      action assigns body collection file formats handlers html inline layout
      locals object partial plain prefixes template variants
    ].freeze

    # The keys used to build the response (passed to `send_data`).
    RESPONSE_KEYS = %i[disposition filename status].freeze

    # The keys the renderer itself interprets (for debugging: return the HTML rather than a PDF).
    RENDERER_KEYS = %i[show_as_html].freeze

    PDF_CONTENT_TYPE = "application/pdf"
    HTML_CONTENT_TYPE = "text/html"

    # The `request.env` key that tells the view helpers about the HTML being rendered for
    # `render pdf:` ([#rendering_view]): whether it goes to a browser (`show_as_html`) or to
    # the engine, which read references differently (the engine wants a file path, the
    # browser a URL it can request), and the options the engine would convert it with, which
    # decide whether it may read a file at all.
    RENDERING_ENV_KEY = "sghtmltopdf.rendering"

    # The options given to `render pdf:` that change what the view helpers write: they decide
    # whether the engine may read a file, and so whether a helper references it by path or
    # embeds it.
    ASSET_ACCESS_KEYS = %i[base_url allow_path disable_local_file_access server_url].freeze

    # The parts of a fragment cache key that keep apart the fragments the view helpers wrote
    # differently: a cached `sghtmltopdf_image_tag` holds the reference for whichever reader
    # it was written for (a browser or the engine), and for the engine, under whichever
    # options it was rendered with. A fragment cached in one action would otherwise be served
    # to another, and a path written where the engine may read it would be served where it
    # may not, leaving the image out of the PDF.
    #
    # `nil` for the engine with none of [ASSET_ACCESS_KEYS] given to `render pdf:`, which
    # leaves the keys of every other fragment as they were. The options come in as a digest:
    # `allow_path` names directories on the server, which have no place in a cache key.
    def self.fragment_cache_key(request)
      rendering = request&.env&.[](RENDERING_ENV_KEY)
      return nil if rendering.nil?

      parts = []
      parts << "sghtmltopdf-show-as-html" if rendering[:show_as_html]
      access = Options.canonicalize(rendering[:options] || {}).slice(*ASSET_ACCESS_KEYS)
      unless access.empty?
        normalized = access.sort.map { |key, value| [key.to_s, Array(value).map(&:to_s)] }
        parts << "sghtmltopdf-assets-#{Digest::SHA256.hexdigest(normalized.inspect)[0, 16]}"
      end
      parts.empty? ? nil : parts.join("-")
    end

    attr_reader :name, :options

    # @param name [String, Symbol, nil] the value given to `pdf:` (the basis of the file name)
    # @param options [Hash] the other options given to `render`
    # @param default_name [String, nil] the file name when `name` is empty
    #   (the controller's `action_name` is expected)
    def initialize(name, options = {}, default_name: nil)
      @name = blank?(name) ? (default_name || "document").to_s : name.to_s
      @options = options.to_h { |key, value| [key.to_sym, value] }
    end

    # Register the renderer with `ActionController::Renderers.add(:pdf)`.
    # Called from the Railtie's Action Controller load hook (`on_load`).
    def self.register!
      ::ActionController::Rendering.prepend(RenderToString)
      ::ActionController::Renderers.add(:pdf) do |name, options|
        renderer = ::Sghtmltopdf::Renderer.new(name, options, default_name: action_name)
        html = renderer.rendering_view(request&.env) { render_to_string(**renderer.render_options) }
        send_data(renderer.body_for(html), **renderer.send_data_options(encoding: html.encoding))
      end
    end

    # Runs the view rendering in the block with `env` (the request's Rack env, or `nil`
    # outside a request) describing the HTML to the view helpers ([RENDERING_ENV_KEY]). The
    # previous value comes back afterwards, so a PDF rendered from inside another view does
    # not change how the rest of that view is written.
    def rendering_view(env)
      return yield if env.nil?

      previous = env[RENDERING_ENV_KEY]
      env[RENDERING_ENV_KEY] = {show_as_html: show_as_html?, options: convert_options}
      begin
        yield
      ensure
        env[RENDERING_ENV_KEY] = previous
      end
    end

    # The options used to render the view.
    def render_options
      options.select { |key, _| RAILS_RENDER_KEYS.include?(key) }
    end

    # The options used for the PDF conversion.
    def convert_options
      known = RAILS_RENDER_KEYS + RESPONSE_KEYS + RENDERER_KEYS
      options.reject { |key, _| known.include?(key) }
    end

    # Turn the rendered HTML into the response body.
    def body_for(html)
      show_as_html? ? html : Sghtmltopdf.render(html, **convert_options)
    end

    def send_data_options(encoding: nil)
      type = content_type
      type = "#{type}; charset=#{encoding.name}" if show_as_html? && encoding
      opts = {type: type, disposition: disposition}
      opts[:filename] = filename unless show_as_html?
      opts[:status] = options[:status] if options.key?(:status)
      opts
    end

    def content_type
      show_as_html? ? HTML_CONTENT_TYPE : PDF_CONTENT_TYPE
    end

    # `filename: "x.pdf"` wins over `pdf: "x"`. The extension is not doubled up.
    def filename
      base = blank?(options[:filename]) ? name : options[:filename].to_s
      base.downcase.end_with?(".pdf") ? base : "#{base}.pdf"
    end

    # The default is `inline` (opened in the browser), as in wicked_pdf.
    def disposition
      blank?(options[:disposition]) ? "inline" : options[:disposition].to_s
    end

    # The equivalent of wicked_pdf's `show_as_html`. It returns the HTML rather than a PDF, so
    # the layout can be inspected in the browser's developer tools. The view helpers then
    # point assets at URLs the browser can request (see [#rendering_view]).
    def show_as_html?
      value = options[:show_as_html]
      !(value.nil? || value == false || value == "false")
    end

    private

    def blank?(value)
      value.nil? || (value.respond_to?(:empty?) && value.empty?)
    end
  end
end
