//! Minimum-cost assignment on a rectangular cost matrix, the role `scipy.optimize.linear_sum_assignment`
//! plays in OmniDocBench's matchers: every row is assigned when there are no more rows than columns,
//! otherwise every column is. The total cost is optimal; among equal-cost assignments the one chosen
//! can differ from SciPy's.

/// Pairs `(row, column)` of a minimum-cost assignment, ordered by row.
pub fn linear_sum_assignment(costs: &[Vec<f64>]) -> Vec<(usize, usize)> {
    let rows = costs.len();
    let cols = costs.first().map_or(0, Vec::len);
    if rows == 0 || cols == 0 {
        return Vec::new();
    }
    let mut pairs = if rows <= cols {
        hungarian(rows, cols, |row, col| costs[row][col])
    } else {
        hungarian(cols, rows, |row, col| costs[col][row])
            .into_iter()
            .map(|(col, row)| (row, col))
            .collect()
    };
    pairs.sort_unstable();
    pairs
}

/// Hungarian algorithm with potentials for `n <= m`; assigns every one of the `n` rows.
fn hungarian(n: usize, m: usize, cost: impl Fn(usize, usize) -> f64) -> Vec<(usize, usize)> {
    let mut row_potential = vec![0.0; n + 1];
    let mut col_potential = vec![0.0; m + 1];
    // `owner[j]` is the 1-based row assigned to 1-based column `j`; column 0 is the virtual start. ~keep
    let mut owner = vec![0usize; m + 1];
    let mut way = vec![0usize; m + 1];
    for row in 1..=n {
        owner[0] = row;
        let mut current_col = 0;
        let mut min_slack = vec![f64::INFINITY; m + 1];
        let mut used = vec![false; m + 1];
        loop {
            used[current_col] = true;
            let current_row = owner[current_col];
            let mut delta = f64::INFINITY;
            let mut next_col = 0;
            for col in 1..=m {
                if used[col] {
                    continue;
                }
                let slack = cost(current_row - 1, col - 1) - row_potential[current_row] - col_potential[col];
                if slack < min_slack[col] {
                    min_slack[col] = slack;
                    way[col] = current_col;
                }
                if min_slack[col] < delta {
                    delta = min_slack[col];
                    next_col = col;
                }
            }
            for col in 0..=m {
                if used[col] {
                    row_potential[owner[col]] += delta;
                    col_potential[col] -= delta;
                } else {
                    min_slack[col] -= delta;
                }
            }
            current_col = next_col;
            if owner[current_col] == 0 {
                break;
            }
        }
        while current_col != 0 {
            let previous = way[current_col];
            owner[current_col] = owner[previous];
            current_col = previous;
        }
    }
    (1..=m)
        .filter(|&col| owner[col] != 0)
        .map(|col| (owner[col] - 1, col - 1))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn total(costs: &[Vec<f64>], pairs: &[(usize, usize)]) -> f64 {
        pairs.iter().map(|&(row, col)| costs[row][col]).sum()
    }

    #[test]
    fn finds_the_minimum_cost_assignment() {
        let costs = vec![vec![4.0, 1.0, 3.0], vec![2.0, 0.0, 5.0], vec![3.0, 2.0, 2.0]];
        let pairs = linear_sum_assignment(&costs);
        assert_eq!(pairs, vec![(0, 1), (1, 0), (2, 2)]);
        assert!((total(&costs, &pairs) - 5.0).abs() < 1e-12);
    }

    #[test]
    fn assigns_every_row_when_columns_outnumber_rows() {
        let costs = vec![vec![0.9, 0.1, 0.5]];
        assert_eq!(linear_sum_assignment(&costs), vec![(0, 1)]);
    }

    #[test]
    fn assigns_every_column_when_rows_outnumber_columns() {
        let costs = vec![vec![0.7], vec![0.2], vec![0.4]];
        assert_eq!(linear_sum_assignment(&costs), vec![(1, 0)]);
    }

    #[test]
    fn empty_matrix_has_no_pairs() {
        assert!(linear_sum_assignment(&[]).is_empty());
        assert!(linear_sum_assignment(&[Vec::new()]).is_empty());
    }
}
