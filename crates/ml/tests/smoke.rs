use burn::tensor::{Device, Tensor};

#[test]
fn burn_cpu_autodiff_runs() {
    let device = Device::flex().autodiff();
    let x: Tensor<2> = Tensor::ones([2, 2], &device).require_grad();
    let y = x.clone() * 2.0f32;
    let grads = y.backward();
    let grad = x.grad(&grads).expect("gradient exists");
    let values: Vec<f32> = grad.to_data().as_slice::<f32>().unwrap().to_vec();
    assert!(values.iter().all(|v| v.is_finite()));
    assert!(values.iter().any(|v| *v != 0.0));
}
