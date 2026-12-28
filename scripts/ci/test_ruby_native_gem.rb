# frozen_string_literal: true

require 'fileutils'
require 'open3'
require 'rbconfig'
require 'rubygems/package'
require 'tmpdir'

script = File.expand_path('package-ruby-native-gem.rb', __dir__)
local = Gem::Platform.local
platform = local.os == 'darwin' ? "#{local.cpu}-darwin" : local.to_s
extension = "lib/xberg_rb.#{RbConfig::CONFIG.fetch('DLEXT')}"
magic = { 'linux' => "\x7fELF".b, 'darwin' => "\xcf\xfa\xed\xfe".b, 'mingw' => 'MZ'.b }.fetch(local.os)
version = '1.4.0'
source = "pkg/xberg-#{version}.gem"
native = "pkg/xberg-#{version}-#{platform}.gem"

# One linear scenario against a single fixture gem. ~keep
# rubocop:disable Metrics/BlockLength
Dir.mktmpdir('xberg-gem-test') do |directory|
  Dir.chdir(directory) do
    FileUtils.mkdir_p(%w[pkg lib ext])
    File.write('lib/xberg.rb', '# fixture')
    File.write('ext/extconf.rb', '# fixture')
    spec = Gem::Specification.new do |gem|
      gem.name = 'xberg'
      gem.version = version
      gem.summary = 'Fixture'
      gem.authors = ['Fixture']
      gem.files = %w[lib/xberg.rb ext/extconf.rb]
      gem.extensions = ['ext/extconf.rb']
    end

    Gem::Package.build(spec, false, false, source)
    original = File.binread(source)

    run = ->(keep) { Open3.capture3(RbConfig.ruby, script, platform, version, keep) }
    _, stderr, status = run.call('true')
    raise 'missing binary passed' if status.success? || !stderr.include?('xberg_rb') || File.exist?(native)

    File.binwrite(extension, 'invalid')
    _, stderr, status = run.call('true')
    raise 'invalid binary passed' if status.success? || !stderr.include?('invalid native extension')

    File.binwrite(extension, "#{magic}fixture")
    %w[true false].each do |keep|
      _, stderr, status = run.call(keep)
      raise stderr unless status.success?

      gem = Gem::Package.new(native)
      unless gem.spec.full_name == "xberg-#{version}-#{platform}" &&
             gem.spec.extensions.empty? &&
             gem.contents.include?(extension)
        raise 'wrong native package'
      end

      raise 'source policy mismatch' unless File.exist?(source) == (keep == 'true')
      raise 'source changed' if keep == 'true' && File.binread(source) != original
    end

    File.binwrite(source, original)
    abi = RbConfig::CONFIG.fetch('ruby_version')
    fat_extension = "lib/xberg_rb/#{abi}/xberg_rb.#{RbConfig::CONFIG.fetch('DLEXT')}"
    _, stderr, status = Open3.capture3(RbConfig.ruby, script, platform, version, 'true', 'fat')
    raise stderr unless status.success?

    fat = Gem::Package.new(native)
    unless fat.contents.include?(fat_extension) && fat.spec.required_ruby_version.to_s == '>= 0'
      raise 'wrong fat package'
    end

    _, stderr, status = Open3.capture3(RbConfig.ruby, script, platform, version, 'true', 'extension')
    raise stderr unless status.success?

    staged = "pkg/ext/#{fat_extension}"
    raise 'extension not staged' unless File.file?(staged)

    other = File.join('dist', 'rubyext-label-ruby9.9', File.dirname(fat_extension).sub(%r{/[^/]+\z}, '/9.9.0'))
    FileUtils.mkdir_p(other)
    FileUtils.cp(staged, File.join(other, File.basename(staged)))
    FileUtils.mkdir_p('dist/rubygems-label')
    FileUtils.cp(native, 'dist/rubygems-label/')
    merge = File.expand_path('merge-ruby-native-gems.rb', __dir__)
    _, stderr, status = Open3.capture3(RbConfig.ruby, merge, 'dist', "#{abi},9.9.0", "label:#{platform}")
    raise stderr unless status.success?

    _, stderr, status = Open3.capture3(RbConfig.ruby, merge, 'dist', "#{abi},8.8.0", "label:#{platform}")
    raise 'missing ABI passed' if status.success? || !stderr.include?('8.8.0')
  end
end
# rubocop:enable Metrics/BlockLength

puts('Native gem packaging controls passed')
