# Dutch Blitz Server Requirements

- Service should coordinate gameplay according to the rules specified in RULES.MD.
- Server should be a rest API design
- Server should be written using Rust
- A game will start when enough players have joined according to the configure number of players.
- Each game will be assigned a unique ID
- The start of gameplay should be a synchronous call to a start method, which synchronously waits until all clients have called it. Once all clients have connected, the responses with the game state should be returned as concurrently as possible, so gameplay can begin immediately.
- The game state should be threadsafe, as multiple actions can occur simultaneously which impact the same game piece.
- Build a test suite to validate rules and game mechanics. Test should be able to reference specific gameplay states to allow for testing of conditions, when the game uses random card ordering.
- Build a simple test client who only prints out the current state for that player. This will be enhance in future work to be a player agent.
- The gameplay from the client should be logged, so that it can be used for training neural networks in the future. This should include the status of the piles, the number of card left, the action the client requested, the server's response, and the new status of the piles if they was a change.
- Design a webhook-like page and API for a non-player monitoring client to connect and display gameplay state. The expectation is updated in pile and score status will be reflected in the monitoring client as changes are made. I want to be able to see the game as it is played. Limit initial scope to just a list of activity, similar to the logs.