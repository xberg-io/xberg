```ruby title="Ruby"
require 'json'
require 'open3'

# Reads until the response to request +id+ arrives, skipping notifications.
def result_of(stdout, id)
  stdout.each_line do |line|
    message = JSON.parse(line)
    next unless message['id'] == id
    raise message['error'].to_s if message['error']

    return message['result']
  end
  raise 'the server closed the connection'
end

Open3.popen2('xberg', 'mcp') do |stdin, stdout, wait_thr|
  stdin.puts JSON.generate(
    jsonrpc: '2.0',
    id: 1,
    method: 'initialize',
    params: {
      protocolVersion: '2025-06-18',
      capabilities: {},
      clientInfo: { name: 'xberg-example', version: '1.0.0' }
    }
  )
  result_of(stdout, 1)

  stdin.puts JSON.generate(jsonrpc: '2.0', method: 'notifications/initialized')
  stdin.puts JSON.generate(
    jsonrpc: '2.0',
    id: 2,
    method: 'tools/call',
    params: {
      name: 'extract',
      arguments: { input: { kind: 'uri', uri: 'document.pdf' } }
    }
  )
  result = result_of(stdout, 2)

  # The text block holds the extraction result as JSON.
  puts result['content'][0]['text']

  stdin.close
  wait_thr.join
end
```
